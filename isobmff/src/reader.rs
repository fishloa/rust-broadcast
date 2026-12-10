//! The sans-IO MP4 reader: it asks the caller for structure bytes and yields
//! every track, then one sample descriptor at a time.
//!
//! The reader owns the bytes of one `moov` or one `moof` at a time and nothing
//! else. Sample data never passes through it: a [`SampleRef`] says where the
//! bytes are, and the caller fetches that range itself. A progressive file
//! whose `moov` follows a multi-gigabyte `mdat` is reached by skipping the
//! media box by its declared size, so the walk costs only box headers; over a
//! forward-only source that file is a typed
//! [`Error::MoovAfterMdatForwardOnly`].
//!
//! A fragmented file (a `moov` with `mvex`) is walked one `moof` at a time:
//! the fragment's box is read under [`Limits::max_fragment_bytes`], its `trex`
//! defaults applied, and the following `mdat` payload ranges learned from their
//! headers. [`Step::Fragment`] followed by one [`Step::Sample`] per sample is
//! emitted as soon as every run of the fragment's `traf`s resolves inside the
//! payloads located so far, before the walk asks for anything past that media,
//! so a forward-only source still has the sample bytes ahead of it. A run that
//! addresses a later `mdat` keeps the fragment pending until that box is
//! located. Fragment sample data is addressed by [`crate::frag_offsets`] with
//! those ranges, never with a slice of the file, so no byte inside an `mdat`
//! payload is ever requested.
//!
//! Driving is [`Reader::step`] / [`Reader::supply`]: each `step` returns either
//! a [`Step::Need`] range to supply or a typed step, and `supply` accepts
//! exactly the outstanding range. See the streaming-first design §4.2 and §4.4
//! (`docs/superpowers/specs/2026-11-24-streaming-first-containers-design.md`)
//! and ISO/IEC 14496-12:2026 §4.2, §8.2-§8.7
//! (`private/specs-verified/mpeg/isobmff/iso-iec-14496-12-2026.md`).

use alloc::collections::VecDeque;
use alloc::string::ToString;
use alloc::vec::Vec;
use broadcast_core::range::ByteRange;
use core::cmp::Ordering;

use broadcast_core::Parse;
use broadcast_core::timescale::{Rounding, Timescale, rescale_u64};

use crate::box_support::OpaqueBox;
use crate::box_types::{
    BOX_HEADER_MIN_SIZE, BOX_TYPE_OFFSET, BOX_TYPE_SIZE, BoxHeader, BoxItem, BoxIter,
    FULLBOX_EXTRA_SIZE, parse_box,
};
use crate::cenc::{SampleEncryptionGroupEntry, TrackEncryptionBox, sinf_of_sample_entry};
use crate::error::{Error, Result};
use crate::frag_offsets::{DataOrigin, MdatRange, sample_ranges_in_run_located};
use crate::init_segment::{
    MediaBox, MovieBox, SampleEntryVariant, StblChild, TRAK, TrackBox, TrackExtendsBox,
    sample_entry_variant,
};
use crate::limits::Limits;
use crate::metadata::MovieMetadata;
use crate::movie_fragment::{
    MovieFragmentBox, SAMPLE_FLAG_IS_NON_SYNC, TrackFragmentBox, TrafChild, apply_trex_defaults,
};
use crate::plan::{BoxPosition, SamplePlan, TopLevelBox, sample_description, sample_table};
use crate::sample_groups::{SampleGroupDescriptionBox, SampleToGroupBox};
use crate::sample_table::{CursorState, SampleLocation, SampleRef};
use crate::segments::FileTypeBox;
use crate::timing::{
    EditListEntry, MovieFragmentRandomAccessBox, MovieFragmentRandomAccessOffsetBox,
    SegmentIndexBox,
};
use crate::track_reference::TrackReferenceTypeBox;
use crate::writer::SampleAux;
use broadcast_core::ids::TrackId;

/// Largest bytes a top-level box header can occupy: 32-bit `size`, 32-bit
/// `type`, a 64-bit `largesize` and a 16-byte `uuid` usertype
/// (ISO/IEC 14496-12:2026 §4.2).
const MAX_BOX_HEADER_BYTES: u64 = 32;

/// A box header occupies at least `size` + `type` (§4.2).
const MIN_BOX_HEADER_BYTES: u64 = BOX_HEADER_MIN_SIZE as u64;

/// A sample description starts with a FullBox header then a 32-bit entry count
/// (ISO/IEC 14496-12:2026 §8.5.2).
const STSD_ENTRY_COUNT_OFFSET: usize = FULLBOX_EXTRA_SIZE;

/// Depth at which the `moov` walk starts counting: the movie box is one.
const MOOV_DEPTH: u32 = 1;
/// Depth of a `trak` inside `moov`.
const TRAK_DEPTH: u32 = MOOV_DEPTH + 1;
/// Depth of a `mdia` inside `trak`.
const MDIA_DEPTH: u32 = TRAK_DEPTH + 1;
/// Depth of a `minf` inside `mdia`.
const MINF_DEPTH: u32 = MDIA_DEPTH + 1;
/// Depth of a `stbl` inside `minf`.
const STBL_DEPTH: u32 = MINF_DEPTH + 1;
/// Depth of a `stsd` inside `stbl`.
const STSD_DEPTH: u32 = STBL_DEPTH + 1;

/// Bytes of a `mfro` box, header included: the trailer a reader looks at to
/// find a trailing `mfra` (ISO/IEC 14496-12:2026 §8.8.11).
const MFRO_BOX_LEN: u64 = 16;

/// Bytes one resynchronisation scan window covers.
const SCAN_WINDOW: u64 = 4_096;

/// Four-CCs a resynchronisation scan accepts as a top-level box header.
fn resync_type(fourcc: &[u8; BOX_TYPE_SIZE]) -> bool {
    matches!(
        fourcc,
        b"ftyp"
            | b"styp"
            | b"moov"
            | b"moof"
            | b"mdat"
            | b"sidx"
            | b"ssix"
            | b"mfra"
            | b"free"
            | b"skip"
            | b"imda"
            | b"emsg"
            | b"prft"
    )
}

/// Width of a 64-bit `largesize` field.
const LARGESIZE_WIDTH: usize = 8;

/// What a sample table the walk had to do without is reported as.
const WHAT_TABLE_IGNORED: &str = "table-ignored";
/// What multi-key `senc` entries that fit neither key index width are reported as.
const WHAT_KEY_INDEX_WIDTH_UNSETTLED: &str = "key-index-width-unsettled";
/// What samples the tables could not address are reported as.
const WHAT_SAMPLES_DROPPED: &str = "samples-dropped";
/// What an `stsc` run that names no `stsd` entry is reported as.
const WHAT_DESCRIPTION_INDEX_REPAIRED: &str = "description-index-repaired";
/// What a track with no usable sample table is reported as.
const WHAT_TRACK_DROPPED: &str = "track-dropped";
/// What a track whose sample data is in another file is reported as.
const WHAT_EXTERNAL_DATA: &str = "external-data-reference";
const WHAT_UNKNOWN_DATA_ENTRY: &str = "unknown-data-reference";
/// What a duration derived from the samples is reported as.
const WHAT_DURATION_DERIVED: &str = "duration-derived";
/// What a `trun` duration that runs past the 64-bit range is reported as.
const WHAT_DECODE_TIME_OVERFLOW: &str = "decode-time-overflow";
/// What a `dref` bias that runs a sample past the 64-bit range is reported as.
const WHAT_SAMPLE_OFFSET_OVERFLOW: &str = "sample-offset-overflow";
/// What a `sidx` reference whose end runs past the 64-bit range is reported as.
const WHAT_INDEX_END_OVERFLOW: &str = "index-end-overflow";

/// A header's zero `timescale`: no time in it can mean anything.
fn zero_timescale() -> Error {
    Error::InvalidValue(broadcast_core::error::InvalidValue::new(
        "timescale",
        0,
        "must be non-zero",
    ))
}

/// The report for a `trak` whose own structure cannot be read.
fn track_dropped(offset: u64) -> broadcast_core::damage::Damage {
    broadcast_core::damage::Damage::new(
        broadcast_core::damage::DamageKind::TrackDropped,
        broadcast_core::damage::Severity::Degraded,
        WHAT_TRACK_DROPPED,
    )
    .with_fourcc(*b"trak")
    .with_byte_range(broadcast_core::range::ByteRange::new(offset, 0))
}

/// The report for a track whose sample data is in another file: its samples
/// are yielded as [`SampleLocation::External`], never read from this one.
fn external_data(track: TrackId) -> broadcast_core::damage::Damage {
    broadcast_core::damage::Damage::new(
        broadcast_core::damage::DamageKind::MediaUnitDamaged,
        broadcast_core::damage::Severity::Informational,
        WHAT_EXTERNAL_DATA,
    )
    .with_fourcc(*b"dref")
    .with_track(track)
}

/// The report for a track whose data reference is an entry type this crate
/// does not model: its self-contained flag decides where the data is, and the
/// type is named so a file that depends on it is noticed.
fn unknown_data_entry(track: TrackId) -> broadcast_core::damage::Damage {
    broadcast_core::damage::Damage::new(
        broadcast_core::damage::DamageKind::MediaUnitDamaged,
        broadcast_core::damage::Severity::Informational,
        WHAT_UNKNOWN_DATA_ENTRY,
    )
    .with_fourcc(*b"dref")
    .with_track(track)
}

/// The report for a value from the input that cannot be represented in a
/// sample's time or byte offset: the affected item is dropped, not pinned.
fn overflow_damage(
    what: &'static str,
    fourcc: [u8; BOX_TYPE_SIZE],
) -> broadcast_core::damage::Damage {
    broadcast_core::damage::Damage::new(
        broadcast_core::damage::DamageKind::MediaUnitDropped,
        broadcast_core::damage::Severity::Degraded,
        what,
    )
    .with_fourcc(fourcc)
}

/// The report for a duration derived from the samples because the header
/// stated none.
fn duration_derived(
    fourcc: [u8; BOX_TYPE_SIZE],
    range: Option<ByteRange>,
    track: Option<TrackId>,
    timescale: Timescale,
    duration: u64,
) -> broadcast_core::damage::Damage {
    let Some(end) = i64::try_from(duration).ok() else {
        return broadcast_core::damage::Damage::new(
            broadcast_core::damage::DamageKind::TimelineRepaired,
            broadcast_core::damage::Severity::Informational,
            WHAT_DURATION_DERIVED,
        )
        .with_fourcc(fourcc);
    };
    let mut damage = broadcast_core::damage::Damage::new(
        broadcast_core::damage::DamageKind::TimelineRepaired,
        broadcast_core::damage::Severity::Informational,
        WHAT_DURATION_DERIVED,
    )
    .with_fourcc(fourcc)
    .with_media_time(broadcast_core::damage::MediaTimeRange::new(
        timescale, 0, end,
    ));
    if let Some(range) = range {
        damage = damage.with_byte_range(broadcast_core::range::ByteRange::new(
            range.offset(),
            range.len(),
        ));
    }
    if let Some(track) = track {
        damage = damage.with_track(track);
    }
    damage
}

#[cfg(test)]
mod duration_damage_tests {
    use super::*;

    #[test]
    fn duration_derived_carries_time_range_range_and_track() {
        let damage = duration_derived(
            *b"mdhd",
            Some(ByteRange::new(16, 8)),
            Some(TrackId::new(3)),
            broadcast_core::timescale!(1000),
            25,
        );
        assert_eq!(damage.what(), WHAT_DURATION_DERIVED);
        assert_eq!(damage.fourcc(), Some(*b"mdhd"));
        assert_eq!(damage.location().byte_range(), Some(ByteRange::new(16, 8)));
        assert_eq!(damage.location().track(), Some(TrackId::new(3)));
        assert_eq!(
            damage.location().media_time(),
            Some(broadcast_core::damage::MediaTimeRange::new(
                broadcast_core::timescale!(1000),
                0,
                25,
            ))
        );
    }

    #[test]
    fn duration_derived_omits_media_time_when_duration_overflows_i64() {
        let damage = duration_derived(
            *b"mvhd",
            None,
            None,
            broadcast_core::timescale!(1),
            u64::MAX,
        );
        assert_eq!(damage.what(), WHAT_DURATION_DERIVED);
        assert_eq!(damage.location().media_time(), None);
        assert_eq!(damage.location().byte_range(), None);
        assert_eq!(damage.location().track(), None);
    }
}

/// The report for samples a track's tables describe but the walk cannot
/// address.
/// Give a track whose header states no duration one derived from its samples.
fn inherit_duration(
    info: &mut TrackInfo,
    trak: &TrackBox,
    table_range: Option<ByteRange>,
    tolerated: bool,
    fragmented: bool,
    reports: &mut VecDeque<broadcast_core::damage::Damage>,
) {
    // A fragmented movie states its duration in its fragments, not its
    // headers (§8.8.5), so a zero there is the format's own shape.
    if !tolerated || fragmented || info.duration != 0 {
        return;
    }
    let Some(duration) = sample_table(trak).and_then(crate::sample_table::declared_duration) else {
        return;
    };
    if duration == 0 {
        return;
    }
    info.duration = duration;
    reports.push_back(duration_derived(
        *b"mdhd",
        table_range,
        Some(info.track_id),
        info.timescale,
        duration,
    ));
}

/// The timescale a zero `mvhd` timescale is read as where the reader computes
/// with it; the stored `mvhd` keeps the wire value.
const FALLBACK_MOVIE_TIMESCALE: Timescale = broadcast_core::timescale!(1);

/// The movie timescale the reader computes with: the `mvhd` one, or
/// [`FALLBACK_MOVIE_TIMESCALE`] for a zero one.
fn movie_timescale_of(movie: &MovieBox) -> Timescale {
    movie.mvhd.timescale.unwrap_or(FALLBACK_MOVIE_TIMESCALE)
}

/// Give a movie whose header states no duration one derived from its tracks.
fn inherit_movie_duration(
    movie: &mut MovieBox,
    reports: &mut VecDeque<broadcast_core::damage::Damage>,
) {
    if movie.mvhd.duration != 0 || movie.mvex.is_some() {
        return;
    }
    let movie_timescale = movie_timescale_of(movie);
    let longest = movie
        .tracks
        .iter()
        .filter_map(|trak| {
            let mdhd = trak.mdia.as_ref()?.mdhd.as_ref()?;
            Some(rescale_u64(
                crate::sample_table::declared_duration(sample_table(trak)?)?,
                mdhd.timescale?,
                movie_timescale,
                Rounding::Floor,
            ))
        })
        .max();
    let Some(duration) = longest.filter(|duration| *duration != 0) else {
        return;
    };
    movie.mvhd.duration = duration;
    reports.push_back(duration_derived(
        *b"mvhd",
        None,
        None,
        movie_timescale,
        duration,
    ));
}

fn dropped_samples(track: TrackId, dropped: u32) -> broadcast_core::damage::Damage {
    broadcast_core::damage::Damage::new(
        broadcast_core::damage::DamageKind::MediaUnitDropped,
        broadcast_core::damage::Severity::Degraded,
        WHAT_SAMPLES_DROPPED,
    )
    .with_fourcc(*b"stbl")
    .with_track(track)
    .with_ordinal(u64::from(dropped))
}

/// The offset one past `range`, or an error when the input declares a box
/// that ends past the largest 64-bit offset (it cannot be read).
fn end_of(range: ByteRange) -> Result<u64> {
    range.end().ok_or(Error::InvalidValue(
        broadcast_core::error::InvalidValue::new(
            "box size",
            range.len(),
            "the box ends past the largest 64-bit offset",
        ),
    ))
}

/// A request for `range`, refused when the range ends past the largest
/// 64-bit offset: no caller can supply it.
fn need_step<'a>(range: ByteRange) -> Result<Step<'a>> {
    end_of(range)?;
    Ok(Step::Need(range))
}

/// One identified media data box (`imda`, §8.1.4) the walk has passed.
///
/// A `DataEntryImdaBox` (`imdt`) or `DataEntrySeqNumImdaBox` (`snim`) data
/// reference addresses this box by [`identifier`](Self::identifier); the
/// media-data offsets are relative to the first byte of
/// [`payload`](Self::payload) (§6.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct IdentifiedMediaData {
    identifier: u32,
    payload: ByteRange,
}

impl IdentifiedMediaData {
    /// `imda_identifier`.
    #[must_use]
    pub const fn identifier(&self) -> u32 {
        self.identifier
    }

    /// The payload's byte range: where media-data offset 0 points.
    #[must_use]
    pub const fn payload(&self) -> ByteRange {
        self.payload
    }
}

/// What a sample entry's `data_reference_index` points at (§8.7.2.3, §6.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DataReferenceBase {
    /// The data is in this file, addressed by absolute offsets (`url ` with
    /// the self-contained flag, or no data reference).
    SameFile,
    /// The data is in the `imda` with this identifier (`imdt`).
    Identified(u32),
    /// The data is in the `imda` whose identifier is the fragment's sequence
    /// number (`snim`).
    SequenceNumber,
    /// The data is in another file: a `url ` or `urn ` entry without the
    /// self-contained flag.
    External,
}

/// The `data_reference_index` at offset 14 of a sample entry's bytes
/// (SampleEntry `reserved[6]` then the 16-bit index, §8.5.2.2).
fn entry_data_reference_index(body: &[u8]) -> u16 {
    const DATA_REFERENCE_INDEX_OFFSET: usize = core::mem::size_of::<u32>() * 2 + 6;
    body.get(DATA_REFERENCE_INDEX_OFFSET..DATA_REFERENCE_INDEX_OFFSET + core::mem::size_of::<u16>())
        .map(|bytes| u16::from_be_bytes([bytes[0], bytes[1]]))
        .unwrap_or(1)
}

/// The offsets a track's stsd entries are addressed relative to.
fn track_data_references(
    trak: &crate::init_segment::TrackBox,
    entries: &[SampleEntryInfo],
) -> Vec<DataReferenceBase> {
    let dref = trak
        .mdia
        .as_ref()
        .and_then(|mdia| mdia.minf.as_ref())
        .and_then(|minf| minf.dinf.as_ref())
        .and_then(|dinf| dinf.dref.as_ref());
    entries
        .iter()
        .map(|entry| {
            let index = usize::from(entry_data_reference_index(&entry.body));
            let Some(dref) = dref else {
                return DataReferenceBase::SameFile;
            };
            match index.checked_sub(1).and_then(|i| dref.entries.get(i)) {
                Some(crate::init_segment::DataEntry::Imda(box_)) => {
                    DataReferenceBase::Identified(box_.imda_ref_identifier)
                }
                Some(crate::init_segment::DataEntry::SeqNumImda(_)) => {
                    DataReferenceBase::SequenceNumber
                }
                Some(crate::init_segment::DataEntry::Url(url))
                    if url.flags & crate::init_segment::DATA_ENTRY_SELF_CONTAINED == 0 =>
                {
                    DataReferenceBase::External
                }
                Some(crate::init_segment::DataEntry::Urn(urn))
                    if urn.flags & crate::init_segment::DATA_ENTRY_SELF_CONTAINED == 0 =>
                {
                    DataReferenceBase::External
                }
                Some(crate::init_segment::DataEntry::Other(other))
                    if other_entry_flags(other).is_some_and(|flags| {
                        flags & crate::init_segment::DATA_ENTRY_SELF_CONTAINED == 0
                    }) =>
                {
                    DataReferenceBase::External
                }
                _ => DataReferenceBase::SameFile,
            }
        })
        .collect()
}

/// The FullBox flags of a data entry of a type this crate does not model;
/// `None` when its body is too short to hold them: such an entry states no
/// other file, so its data is read as this file's, bounded by the file, and
/// the entry is reported.
fn other_entry_flags(entry: &crate::box_support::OpaqueBox) -> Option<u32> {
    broadcast_core::wire::Reader::at(&entry.data, 0)
        .u32("data entry flags")
        .ok()
        .map(|word| word & crate::box_types::FULLBOX_FLAGS_MASK)
}

/// Whether any of a track's sample entries names a data entry of a type this
/// crate does not model.
fn uses_unknown_data_entry(
    trak: &crate::init_segment::TrackBox,
    entries: &[SampleEntryInfo],
) -> bool {
    let Some(dref) = trak
        .mdia
        .as_ref()
        .and_then(|mdia| mdia.minf.as_ref())
        .and_then(|minf| minf.dinf.as_ref())
        .and_then(|dinf| dinf.dref.as_ref())
    else {
        return false;
    };
    entries.iter().any(|entry| {
        usize::from(entry_data_reference_index(&entry.body))
            .checked_sub(1)
            .and_then(|index| dref.entries.get(index))
            .is_some_and(|data| matches!(data, crate::init_segment::DataEntry::Other(_)))
    })
}

/// Which file holds the data of a sample with this description index.
fn data_reference_location(bases: &[DataReferenceBase], description_index: u32) -> SampleLocation {
    let external = description_index
        .checked_sub(1)
        .and_then(|index| usize::try_from(index).ok())
        .and_then(|index| bases.get(index))
        == Some(&DataReferenceBase::External);
    if external {
        SampleLocation::External
    } else {
        SampleLocation::ThisFile
    }
}

/// The byte offset a sample referenced through `base` starts at, or `None`
/// when the identified media data box it names has not been walked yet.
fn data_reference_bias(
    bases: &[DataReferenceBase],
    imda: &[IdentifiedMediaData],
    description_index: u32,
) -> Option<u64> {
    let index = usize::try_from(description_index.checked_sub(1)?).ok()?;
    match bases
        .get(index)
        .copied()
        .unwrap_or(DataReferenceBase::SameFile)
    {
        DataReferenceBase::SameFile
        | DataReferenceBase::SequenceNumber
        | DataReferenceBase::External => Some(0),
        DataReferenceBase::Identified(identifier) => imda
            .iter()
            .find(|m| m.identifier == identifier)
            .map(|m| m.payload.offset()),
    }
}

/// The order [`Reader::step`] yields [`Step::Sample`] steps in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum SampleOrder {
    /// Merge tracks by decode time, ties broken by `moov` track order.
    #[default]
    DecodeTime,
    /// Ascending file offset, smallest next offset among the track heads.
    File,
}

/// Whether the caller's byte source can seek backwards.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum Source {
    /// Every requested range can be served, including a backward seek.
    #[default]
    Seekable,
    /// Ranges must not move backwards.
    ForwardOnly,
}

/// How strictly the reader treats known real-world faults.
///
/// Best effort is the default: a fault that still leaves media addressable is
/// carried and reported as a [`Damage`](broadcast_core::damage::Damage), never
/// a silent skip and never a failed file. [`Mode::Strict`] is the explicit
/// opt-in for a validator: any violation is an error.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum Mode {
    /// Any violation is an error. A caller that validates asks for this.
    Strict,
    /// Content still addressable past a fault is carried and the fault is
    /// reported as a [`Damage`](broadcast_core::damage::Damage).
    #[default]
    Permissive,
}

/// Configuration for [`Reader::new`].
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct ReaderConfig {
    limits: Limits,
    total_len: Option<u64>,
    order: SampleOrder,
    source: Source,
    mode: Mode,
    damage_policy: broadcast_core::damage::DamagePolicy,
    registry: Option<crate::registry::BoxRegistry>,
}

impl ReaderConfig {
    /// A configuration under the caller's hostile-input caps, with every
    /// other setting at its neutral value.
    #[must_use]
    pub fn new(limits: Limits) -> Self {
        Self {
            limits,
            total_len: None,
            order: SampleOrder::default(),
            source: Source::default(),
            mode: Mode::default(),
            damage_policy: broadcast_core::damage::DamagePolicy::default(),
            registry: None,
        }
    }

    /// Set the total input length, which lets a box of size 0 run to the end.
    #[must_use]
    pub fn with_total_len(mut self, total_len: Option<u64>) -> Self {
        self.total_len = total_len;
        self
    }

    /// Set the sample delivery order.
    #[must_use]
    pub fn with_order(mut self, order: SampleOrder) -> Self {
        self.order = order;
        self
    }

    /// Set whether the source can seek backwards.
    #[must_use]
    pub fn with_source(mut self, source: Source) -> Self {
        self.source = source;
        self
    }

    /// Set the fault policy.
    #[must_use]
    pub fn with_mode(mut self, mode: Mode) -> Self {
        self.mode = mode;
        self
    }

    /// Set what each report of skipped content means to the caller:
    /// [`Disposition::Report`](broadcast_core::damage::Disposition::Report)
    /// (the default) publishes it and continues,
    /// [`Disposition::Fail`](broadcast_core::damage::Disposition::Fail) stops
    /// the read with that [`Damage`](broadcast_core::damage::Damage) in the
    /// error.
    #[must_use]
    pub fn with_damage_policy(mut self, policy: broadcast_core::damage::DamagePolicy) -> Self {
        self.damage_policy = policy;
        self
    }

    /// Replace the hostile-input caps.
    #[must_use]
    pub fn with_limits(mut self, limits: Limits) -> Self {
        self.limits = limits;
        self
    }

    /// The hostile-input caps.
    #[must_use]
    pub fn limits(&self) -> &Limits {
        &self.limits
    }

    /// The total input length, when the caller knows it.
    #[must_use]
    pub fn total_len(&self) -> Option<u64> {
        self.total_len
    }

    /// The sample delivery order.
    #[must_use]
    pub fn order(&self) -> SampleOrder {
        self.order
    }

    /// Whether the source can seek backwards.
    #[must_use]
    pub fn source(&self) -> Source {
        self.source
    }

    /// The fault policy.
    #[must_use]
    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// What each report of skipped content means to the caller.
    #[must_use]
    pub fn damage_policy(&self) -> &broadcast_core::damage::DamagePolicy {
        &self.damage_policy
    }

    /// Attach a [`BoxRegistry`](crate::registry::BoxRegistry) of private box
    /// types, so a registered `stsd` entry comes back typed in
    /// [`SampleEntryInfo::registered`].
    #[must_use]
    pub fn with_registry(mut self, registry: crate::registry::BoxRegistry) -> Self {
        self.registry = Some(registry);
        self
    }

    /// The attached private box registry, when one was set.
    #[must_use]
    pub fn registry(&self) -> Option<&crate::registry::BoxRegistry> {
        self.registry.as_ref()
    }
}

/// One sample description (`stsd` entry, ISO/IEC 14496-12:2026 §8.5.2).
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct SampleEntryInfo {
    /// The entry's four-CC.
    pub fourcc: [u8; BOX_TYPE_SIZE],
    /// The full sample-entry box bytes, header included, copied from `moov`.
    pub body: Vec<u8>,
    /// The typed parse, or `None` when the entry is an unknown four-CC.
    pub typed: Option<SampleEntryVariant>,
    /// Why a known four-CC's typed parse failed, when it did. `typed` is
    /// `None` in that case and this carries the parser's own message, so a
    /// demuxer can name the real cause (issue #952).
    pub error: Option<alloc::string::String>,
    /// The [`ReaderConfig`]'s private-box-registry parse of this entry, when a
    /// registration matched its four-CC; call
    /// [`RegisteredEntry::downcast_ref`](crate::registry::RegisteredEntry::downcast_ref)
    /// for the concrete type.
    pub registered: Option<crate::registry::RegisteredEntry>,
}

/// A timed-metadata sample entry, as the configured entry variant.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum TimedMetadataEntry<'a> {
    /// `metx` — [`XmlMetaDataSampleEntry`](crate::meta_track::XmlMetaDataSampleEntry).
    Xml(&'a crate::meta_track::XmlMetaDataSampleEntry),
    /// `mett` or `stxt` — [`TextMetaDataSampleEntry`](crate::meta_track::TextMetaDataSampleEntry).
    Text(&'a crate::meta_track::TextMetaDataSampleEntry),
    /// `urim` — [`UriMetaDataSampleEntry`](crate::meta_track::UriMetaDataSampleEntry).
    Uri(&'a crate::meta_track::UriMetaDataSampleEntry),
    /// `mebx` — [`BoxedMetaDataSampleEntry`](crate::meta_track::BoxedMetaDataSampleEntry).
    Boxed(&'a crate::meta_track::BoxedMetaDataSampleEntry),
}

impl TimedMetadataEntry<'_> {
    /// The entry's four-CC.
    #[must_use]
    pub fn fourcc(&self) -> [u8; BOX_TYPE_SIZE] {
        match self {
            Self::Xml(_) => crate::meta_track::METX,
            Self::Text(entry) => entry.codec_type(),
            Self::Uri(_) => crate::meta_track::URIM,
            Self::Boxed(_) => crate::meta_track::MEBX,
        }
    }

    /// The metadata form's URI (`uri `), for a `urim` entry.
    #[must_use]
    pub fn uri(&self) -> Option<&crate::meta_track::UriBox> {
        match self {
            Self::Uri(entry) => Some(entry.uri()),
            _ => None,
        }
    }

    /// The URI initialization data (`uriI`), for a `urim` entry that carries
    /// it.
    #[must_use]
    pub fn uri_init(&self) -> Option<&crate::meta_track::UriInitBox> {
        match self {
            Self::Uri(entry) => entry.uri_init(),
            _ => None,
        }
    }

    /// The key table (`keys`), for a `mebx` entry.
    #[must_use]
    pub fn key_table(&self) -> Option<&crate::meta_track::MetadataKeyTableBox> {
        match self {
            Self::Boxed(entry) => Some(entry.key_table()),
            _ => None,
        }
    }

    /// The XML namespaces (`utf8list`), for a `metx` entry.
    #[must_use]
    pub fn namespace(&self) -> Option<&[u8]> {
        match self {
            Self::Xml(entry) => Some(entry.namespace()),
            _ => None,
        }
    }

    /// The MIME format, for a `mett`/`stxt` entry.
    #[must_use]
    pub fn mime_format(&self) -> Option<&[u8]> {
        match self {
            Self::Text(entry) => Some(entry.mime_format()),
            _ => None,
        }
    }
}

impl SampleEntryInfo {
    /// The timed-metadata entry this sample description is, when it is one
    /// (§12.3.3, §12.5.3, §12.8.4.1).
    #[must_use]
    pub fn timed_metadata(&self) -> Option<TimedMetadataEntry<'_>> {
        match self.typed.as_ref()? {
            crate::init_segment::SampleEntryVariant::Metx(entry) => {
                Some(TimedMetadataEntry::Xml(entry))
            }
            crate::init_segment::SampleEntryVariant::Text(entry) => {
                Some(TimedMetadataEntry::Text(entry))
            }
            crate::init_segment::SampleEntryVariant::Urim(entry) => {
                Some(TimedMetadataEntry::Uri(entry))
            }
            crate::init_segment::SampleEntryVariant::Mebx(entry) => {
                Some(TimedMetadataEntry::Boxed(entry))
            }
            _ => None,
        }
    }

    /// The hint sample entry this description is, when it is one (§9.1.2,
    /// §9.2.3, §9.3.3, §9.4.1–9.4.4).
    #[must_use]
    pub fn hint(&self) -> Option<&crate::hint::HintSampleEntry> {
        match self.typed.as_ref()? {
            crate::init_segment::SampleEntryVariant::Hint(entry) => Some(entry),
            _ => None,
        }
    }

    /// The bit-rate declaration (`btrt`, §8.5.2) this sample description
    /// carries, when present.
    #[must_use]
    pub fn bit_rate(&self) -> Option<crate::sample_entries::BitRateBox> {
        self.entry_body(b"btrt")
            .and_then(|body| crate::sample_entries::BitRateBox::parse_body(body).ok())
    }

    /// The restriction scheme (`rinf`, §13.5.3) this sample description
    /// carries, when it carries one — either because the entry's four-CC is a
    /// restricted code (`resv`, `resa`, …) or because an advisory `rinf` sits
    /// inside an untransformed entry.
    #[must_use]
    pub fn restricted_scheme(&self) -> Option<crate::scheme::RestrictedSchemeInfoBox> {
        self.entry_child(b"rinf")
            .and_then(|bytes| crate::scheme::RestrictedSchemeInfoBox::parse(bytes).ok())
    }

    /// The scrambling scheme (`scrb`, §13.4.8) this sample description
    /// carries, when it carries one.
    #[must_use]
    pub fn scramble_scheme(&self) -> Option<crate::scheme::ScrambleSchemeInfoBox> {
        self.entry_child(b"scrb")
            .and_then(|bytes| crate::scheme::ScrambleSchemeInfoBox::parse(bytes).ok())
    }

    /// The complete-track information (`cinf`, §13.6.3) an incomplete track's
    /// sample description carries, when it carries one.
    #[must_use]
    pub fn complete_track_info(&self) -> Option<crate::scheme::CompleteTrackInfoBox> {
        self.entry_child(b"cinf")
            .and_then(|bytes| crate::scheme::CompleteTrackInfoBox::parse(bytes).ok())
    }

    /// The ambient viewing environment (`amve`, §12.1.9) this visual sample
    /// description carries, when it carries one.
    #[must_use]
    pub fn ambient_viewing_environment(
        &self,
    ) -> Option<crate::visual_ext::AmbientViewingEnvironmentBox> {
        self.entry_body(b"amve")
            .and_then(|body| crate::visual_ext::AmbientViewingEnvironmentBox::parse(body).ok())
    }

    /// The content colour volume (`cclv`, §12.1.8) this visual sample
    /// description carries, when it carries one.
    #[must_use]
    pub fn content_colour_volume(&self) -> Option<crate::visual_ext::ContentColourVolumeBox> {
        self.entry_body(b"cclv")
            .and_then(|body| crate::visual_ext::ContentColourVolumeBox::parse(body).ok())
    }

    /// The HDR Vivid configuration (`cuvv`, T/UWA 005.2-1 Table 7) this
    /// sample description carries, when it carries one.
    #[must_use]
    pub fn cuvv_configuration(&self) -> Option<crate::hdr_vivid::CuvvConfigurationBox> {
        self.entry_child(&crate::hdr_vivid::CUVV)
            .and_then(|bytes| crate::hdr_vivid::CuvvConfigurationBox::parse(bytes).ok())
    }

    /// The stereoscopic layout (`st3d`, Spherical Video V2) this visual
    /// sample description carries, when it carries one.
    #[must_use]
    pub fn stereoscopic_3d(&self) -> Option<crate::spherical::Stereoscopic3dBox> {
        self.entry_child(&crate::spherical::ST3D)
            .and_then(|bytes| crate::spherical::Stereoscopic3dBox::parse(bytes).ok())
    }

    /// The spherical video metadata (`sv3d`, Spherical Video V2) this visual
    /// sample description carries, when it carries one.
    #[must_use]
    pub fn spherical_video(&self) -> Option<crate::spherical::SphericalVideoBox> {
        self.entry_child(&crate::spherical::SV3D)
            .and_then(|bytes| crate::spherical::SphericalVideoBox::parse(bytes).ok())
    }

    /// The VP binding's mastering display metadata (`SmDm`) this visual
    /// sample description carries, when it carries one.
    #[must_use]
    pub fn vp_mastering_display(&self) -> Option<crate::vp_codec::VpMasteringDisplayMetadataBox> {
        self.entry_child(&crate::vp_codec::SMDM)
            .and_then(|bytes| crate::vp_codec::VpMasteringDisplayMetadataBox::parse(bytes).ok())
    }

    /// The VP binding's content light level (`CoLL`) this visual sample
    /// description carries, when it carries one.
    #[must_use]
    pub fn vp_content_light_level(&self) -> Option<crate::vp_codec::VpContentLightLevelBox> {
        self.entry_child(&crate::vp_codec::COLL)
            .and_then(|bytes| crate::vp_codec::VpContentLightLevelBox::parse(bytes).ok())
    }

    /// One child box of the entry's payload, by four-CC.
    fn entry_body(&self, fourcc: &[u8; BOX_TYPE_SIZE]) -> Option<&[u8]> {
        self.entry_child(fourcc)
            .and_then(|bytes| parse_box(bytes).ok())
            .map(|(item, _)| item.body)
    }

    /// One child box of the entry, by four-CC, from the entry's own bytes.
    ///
    /// The children start after the entry's fixed part (§8.5.2.2, §12.1.3,
    /// §12.2.3), which the typed entry reports; an entry no typed form parsed
    /// falls back to its four-CC's class.
    fn entry_child(&self, fourcc: &[u8; BOX_TYPE_SIZE]) -> Option<&[u8]> {
        let body = parse_box(&self.body).ok()?.0.body;
        let fixed = self.entry_fixed_len();
        let region = body.get(fixed..)?;
        crate::box_types::BoxIter::new(region)
            .filter_map(|child| child.ok())
            .find(|child| child.four_cc() == *fourcc)
            .map(|child| child.bytes)
    }

    /// The SampleEntry fixed-part length this entry uses, in bytes.
    fn entry_fixed_len(&self) -> usize {
        self.typed.as_ref().map_or_else(
            || crate::init_segment::SampleEntryVariant::untyped_fixed_len(&self.fourcc),
            crate::init_segment::SampleEntryVariant::fixed_len,
        )
    }

    /// The channel layout (`chnl`, §12.2.4) this audio entry carries, when
    /// present.
    #[must_use]
    pub fn channel_layout(&self) -> Option<crate::audio_boxes::ChannelLayoutBox> {
        self.typed.as_ref()?.channel_layout()
    }

    /// The downmix instructions (`dmix`, §12.2.5) this audio entry carries,
    /// parsed against the entry's base channel count.
    #[must_use]
    pub fn downmix_instructions(
        &self,
        base_channel_count: u8,
    ) -> Option<crate::audio_boxes::DownMixInstructionsBox> {
        self.typed
            .as_ref()?
            .downmix_instructions(base_channel_count)
    }
}

/// Every fact the reader surfaces about one track, including tracks the media
/// IR has no mapping for.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct TrackInfo {
    /// The `tkhd.track_ID` (§8.3.2).
    pub track_id: TrackId,
    /// The `hdlr.handler_type` (§8.4.3).
    pub handler: [u8; BOX_TYPE_SIZE],
    /// The `mdhd.timescale` (§8.4.2).
    pub timescale: Timescale,
    /// The `mdhd.duration`, in the track timescale (§8.4.2).
    pub duration: u64,
    /// The full track header fields (§8.3.2).
    pub header: crate::init_segment::TrackHeaderBox,
    /// The `tref` references (§8.3.3), preserving wire order.
    pub references: Vec<TrackReferenceTypeBox>,
    /// The `elst` entries, unapplied (§8.6.6).
    pub edits: Vec<EditListEntry>,
    /// The `stsd` entries in wire order; `description_index` on a sample is
    /// one-based into this list.
    pub entries: Vec<SampleEntryInfo>,
    /// The QuickTime track aperture dimensions (`tapt`), when present.
    pub tapt: Option<crate::quicktime::TrackApertureModeDimensionsBox>,
    /// The QuickTime track loading settings (`load`), when present.
    pub preload: Option<crate::quicktime::PreloadBox>,
    /// The extended language tag (`elng`, §8.4.6), when present.
    pub extended_language: Option<crate::track_desc::ExtendedLanguageBox>,
    /// The track groups (`trgr`, §8.3.4), when present.
    pub track_groups: Option<crate::track_desc::TrackGroupBox>,
    /// The track's kind labels (`kind`, §8.10.4), in wire order.
    pub kinds: Vec<crate::track_desc::KindBox>,
    /// The track's labels (`labl`, §8.10.5), in wire order.
    pub labels: Vec<crate::audio_boxes::LabelBox>,
    /// The track's audio loudness declaration (`ludt`, §12.2.7), when present.
    pub loudness: Option<crate::audio_boxes::LoudnessBox>,
    /// The track selection (`tsel`, §8.10.3), when present.
    pub track_selection: Option<crate::track_desc::TrackSelectionBox>,
    /// The media information header (`vmhd`/`smhd`/`nmhd`/`hmhd`/`vvhd`,
    /// §8.4.5), when the crate models it.
    pub media_header: Option<crate::init_segment::MediaInformationHeader>,
    /// The track's sub-tracks (`strk`, §8.13.3), in wire order.
    pub subtracks: Vec<crate::track_desc::SubTrackBox>,
    /// The samples a decoder must decode before its output is correct, from a
    /// `prol` or a negative `roll` sample-group distance (§10.1). This is a
    /// decoder pre-roll requirement, not a gapless trim.
    pub pre_roll: Option<u32>,
    /// The movie's or the track's iTunes gapless facts ([`crate::metadata::Itunsmpb`]),
    /// when the file states them. A track-level item wins over a movie-level
    /// one; a movie-level item applies only when the file has one audio track.
    pub itunsmpb: Option<crate::metadata::Itunsmpb>,
    /// The hint information (`hnti`, §9.1.4), when the track's `udta` carries
    /// one.
    pub hint_information: Option<crate::hint::HintInformationBox>,
    /// The hint statistics (`hinf`, §9.1.5), when the track's `udta` carries
    /// one.
    pub hint_statistics: Option<crate::hint::HintStatisticsBox>,
    /// The `seig` sample group entries of a protected track's `stbl` (ISO/IEC
    /// 23001-7): the keys it rotates through, in `sgpd` order, as the
    /// [`Reader`] resolves them beside the track's `tenc` (empty from
    /// [`TrackInfo::from_trak`], which reads no protection). Each sample names
    /// the one that applies to it in [`SampleRef::encryption_group`]; a
    /// fragment may add its own.
    pub encryption_groups: Vec<SampleEncryptionGroupEntry>,
}

impl TrackInfo {
    /// Whether this is an image sequence track: handler type `pict`
    /// (ISO/IEC 23008-12:2025 7.1, 7.2.2).
    #[must_use]
    pub const fn is_image_sequence(&self) -> bool {
        matches!(&self.handler, b"pict")
    }

    /// The first sample entry's Coding Constraints box (`ccst`, 7.2.3), when
    /// the entry carries one.
    #[must_use]
    pub fn coding_constraints(&self) -> Option<crate::image_sequence::CodingConstraintsBox> {
        self.entries
            .iter()
            .find_map(|entry| find_entry_child(&entry.body, &crate::image_sequence::CCST))
            .and_then(|bytes| crate::image_sequence::CodingConstraintsBox::parse(&bytes).ok())
    }

    /// The first sample entry's Auxiliary Type Info box (`auxi`, 7.5.3).
    #[must_use]
    pub fn auxiliary_type_info(&self) -> Option<crate::image_sequence::AuxiliaryTypeInfoBox> {
        self.entries
            .iter()
            .find_map(|entry| find_entry_child(&entry.body, &crate::image_sequence::AUXI))
            .and_then(|bytes| crate::image_sequence::AuxiliaryTypeInfoBox::parse(&bytes).ok())
    }

    /// The reader's track view for an already-parsed `trak`.
    ///
    /// It carries no movie metadata, so [`itunsmpb`](Self::itunsmpb) is always
    /// `None`; use [`Reader`] or [`MovieBox`] for
    /// the file's item list.
    ///
    /// A caller that holds the whole `moov` (the whole-input demuxers) needs
    /// the same per-track facts [`Reader`] surfaces in [`Step::Tracks`]. This
    /// is that view, built from the typed box tree: each `stsd` entry is
    /// serialised back to its own box bytes so [`SampleEntryInfo::body`] is
    /// the bytes the reader would have copied. `handler` is zero when the
    /// `trak` carries no `hdlr`, which the whole-input demuxers never read.
    pub fn from_trak(trak: &TrackBox, limits: &Limits) -> Result<Self> {
        use broadcast_core::{Parse, Serialize};
        let mdia = trak
            .mdia
            .as_ref()
            .ok_or(Error::UnexpectedBox { expected: "mdia" })?;
        let mdhd = mdia
            .mdhd
            .as_ref()
            .ok_or(Error::UnexpectedBox { expected: "mdhd" })?;
        let minf = mdia
            .minf
            .as_ref()
            .ok_or(Error::UnexpectedBox { expected: "minf" })?;
        let stbl = minf
            .stbl
            .as_ref()
            .ok_or(Error::UnexpectedBox { expected: "stbl" })?;
        let stsd = stbl
            .children
            .iter()
            .find_map(|child| match child {
                StblChild::Stsd(stsd) => Some(Ok(stsd.clone())),
                StblChild::Opaque(bytes)
                    if bytes.len() >= BOX_HEADER_MIN_SIZE
                        && &bytes[BOX_TYPE_OFFSET..BOX_HEADER_MIN_SIZE] == b"stsd" =>
                {
                    Some(crate::init_segment::SampleDescriptionBox::parse(
                        bytes.as_slice(),
                    ))
                }
                _ => None,
            })
            .ok_or(Error::UnexpectedBox { expected: "stsd" })??;
        let mut entries = Vec::with_capacity(stsd.entries.len());
        for entry in &stsd.entries {
            let mut body = alloc::vec![0u8; entry.serialized_len()];
            let len = entry.serialize_into(&mut body)?;
            body.truncate(len);
            let mut fourcc = [0u8; BOX_TYPE_SIZE];
            if body.len() >= BOX_HEADER_MIN_SIZE {
                fourcc.copy_from_slice(&body[BOX_TYPE_OFFSET..BOX_HEADER_MIN_SIZE]);
            }
            entries.push(SampleEntryInfo {
                fourcc,
                body,
                typed: match entry {
                    SampleEntryVariant::Unknown(_) => None,
                    known => Some(known.clone()),
                },
                error: None,
                registered: None,
            });
        }
        let references = match trak.track_references()? {
            Some(reference) => reference.references,
            None => Vec::new(),
        };
        let edits = match trak.edts.as_ref().and_then(|edts| edts.elst.as_ref()) {
            Some(elst) => elst.entries.clone(),
            None => Vec::new(),
        };
        let tapt = trak
            .opaque
            .iter()
            .find(|b| b.box_type == crate::quicktime::aperture::TAPT)
            .and_then(|b| {
                crate::quicktime::TrackApertureModeDimensionsBox::parse_body(&b.data).ok()
            });
        let preload = trak
            .opaque
            .iter()
            .find(|b| b.box_type == crate::quicktime::preload::LOAD)
            .and_then(|b| crate::quicktime::PreloadBox::parse_body(&b.data).ok());
        let desc = track_description(trak, limits);
        Ok(Self {
            track_id: trak.tkhd.track_id,
            handler: mdia
                .hdlr
                .as_ref()
                .map_or([0u8; BOX_TYPE_SIZE], |hdlr| hdlr.handler_type),
            timescale: mdhd.timescale.ok_or_else(zero_timescale)?,
            duration: mdhd.duration,
            header: trak.tkhd.clone(),
            references,
            edits,
            entries,
            tapt,
            preload,
            extended_language: desc.extended_language,
            track_groups: desc.track_groups,
            kinds: desc.kinds,
            labels: desc.labels,
            loudness: desc.loudness,
            track_selection: desc.track_selection,
            media_header: desc.media_header,
            subtracks: desc.subtracks,
            pre_roll: track_pre_roll(trak),
            itunsmpb: None,
            hint_information: desc.hint_information,
            hint_statistics: desc.hint_statistics,
            encryption_groups: Vec::new(),
        })
    }
}

/// One fragment (`moof`) the reader is about to hand out samples for.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct FragmentInfo {
    /// The `mfhd.sequence_number` (§8.8.2).
    pub sequence_number: u32,
    /// The `moof` box's own byte range, header included.
    pub moof: ByteRange,
    /// The tracks this fragment carries samples for, in `traf` order.
    pub tracks: Vec<TrackId>,
    /// How this fragment states itself: its `tfhd`/`trun` field choices, run
    /// splits, child order and the boxes between it and the previous
    /// fragment. The writer reproduces it byte for byte.
    pub layout: crate::frag_layout::FragmentLayout,
    /// The subsegment index (`ssix`, §8.14.4) seen before this fragment,
    /// beside the `sidx`.
    pub subsegment_index: Option<crate::index_boxes::SubsegmentIndexBox>,
    /// The movie's level assignment (`leva`, §8.8.13), when `mvex` carries
    /// one.
    pub level_assignment: Option<crate::index_boxes::LevelAssignmentBox>,
}

/// A typed top-level box that signals something about the fragment it
/// precedes.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum FragmentPrelude {
    /// An ATSC event information box (`evti`, A/337 Table 4.2); one or more
    /// may precede a `moof`.
    EventInformation(crate::atsc_event::EventInformationBox),
    /// An A/B watermark pace box (`wmpi`, ETSI TS 104 002 5.5.3.4), one per
    /// segment.
    WatermarkPaceInfo(crate::watermark::WMPaceInfoBox),
}

impl FragmentPrelude {
    /// The box type this entry was read from.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::EventInformation(_) => "evti",
            Self::WatermarkPaceInfo(_) => "wmpi",
        }
    }
}

broadcast_core::impl_spec_display!(FragmentPrelude);

/// A fault the best-effort default tolerated, published once as
/// [`Step::Damage`] through [`Warning::to_damage`].
///
/// Each variant names the box or sample table row that carried the fault and
/// the absolute file offset it starts at. A warning never invents a field
/// value: the reader keeps what the file states and drops only what it cannot
/// address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Warning {
    /// A box inside `moov` declared a size past its parent; it was clamped to
    /// the parent's end.
    ClampedBox {
        /// The four-CC of the clamped box.
        box_type: [u8; BOX_TYPE_SIZE],
        /// Absolute offset of the box.
        offset: u64,
    },
    /// A known sample-entry four-CC did not parse; the entry was kept raw, with
    /// no typed form.
    UnparseableSampleEntry {
        /// The original four-CC.
        fourcc: [u8; BOX_TYPE_SIZE],
        /// Absolute offset of the entry.
        offset: u64,
    },
    /// An `mp4a` sound entry's `wave` atom carried no `esds`.
    WaveWithoutEsds {
        /// Absolute offset of the `wave` atom.
        offset: u64,
    },
    /// An Apple TN2162 uncompressed Y'CbCr sample entry lacked an extension
    /// TN2162 makes mandatory; the entry was read as it is.
    UncompressedYCbCrExtensionMissing {
        /// The entry's four-CC (`2vuy`, `v210`, ...).
        fourcc: [u8; BOX_TYPE_SIZE],
        /// What is missing.
        finding: crate::quicktime::UncompressedYCbCrFinding,
        /// Absolute offset of the entry.
        offset: u64,
    },
    /// A QuickTime `chan` atom stated more channel descriptions than it holds;
    /// the atom is kept as it is and the descriptions it holds are read.
    ChannelLayoutTruncated {
        /// `mNumberChannelDescriptions` as stated.
        declared: u32,
        /// The descriptions the atom holds.
        held: u32,
        /// Absolute offset of the sample entry.
        offset: u64,
    },
    /// A `moof` carried a `traf` for a track the `moov` never declared; its
    /// samples were left out. One warning per such `traf`, at the fragment.
    UndeclaredTrack {
        /// The `tfhd` track identifier that no `trak` declares.
        track_id: TrackId,
        /// Absolute offset of the `moof`.
        offset: u64,
    },
    /// A `traf`'s `tfdt` stated a decode time before the end of the track's
    /// previous fragment. The fragment's samples keep the stated times: the
    /// track's decode time goes back here (a period restart, a splice or a
    /// wrong `tfdt`).
    DecodeTimeRegressed {
        /// The track.
        track_id: TrackId,
        /// The `base_media_decode_time` the `tfdt` stated.
        stated: u64,
        /// The decode time the previous fragment ended at.
        expected: u64,
        /// Absolute offset of the `moof`.
        offset: u64,
    },
    /// A `moof` carried more than one `traf` for a track. The track's samples
    /// of every such `traf` are resolved once, from the first one's header.
    /// One warning per track at the fragment.
    RepeatedTrackFragment {
        /// The `tfhd` track identifier carried more than once.
        track_id: TrackId,
        /// Absolute offset of the `moof`.
        offset: u64,
    },
    /// A `senc` with multi-key entries whose size matches neither key index
    /// width (8 or 16 bits before each IV): the first width that reads was
    /// used, and the samples read with it are marked so a decryption refuses them.
    KeyIndexWidthUnsettled {
        /// Absolute offset of the `moof`.
        offset: u64,
    },
    /// The movie header timescale was zero; it was treated as 1 so the walk can
    /// continue. Durations in the movie timescale are unknown.
    ZeroMovieTimescale {
        /// Absolute offset of the `mvhd` box.
        offset: u64,
    },
    /// The final `mdat` was truncated; samples fully inside the input were
    /// emitted.
    TruncatedMdat {
        /// Absolute offset of the first range or box past the input end.
        offset: u64,
    },
    /// A final fragment (`moof` or its `mdat`) was truncated.
    TruncatedFragment {
        /// Absolute offset of the truncated fragment box.
        offset: u64,
    },
    /// A `moof` addresses sample data in an `mdat` the forward-only source has
    /// already streamed past; the fragment is dropped.
    FragmentDataBehindPosition {
        /// Absolute offset of the `moof`.
        offset: u64,
    },
    /// A `moof` in the middle of the file was malformed; the walk continued
    /// with the next fragment.
    MalformedFragment {
        /// Absolute offset of the malformed `moof`.
        offset: u64,
    },
    /// A box the reader typed carried bytes past its last declared field.
    /// They are kept verbatim and written back with the box; nothing about the
    /// table is lost.
    TrailingBytes {
        /// The four-CC of the box.
        box_type: [u8; BOX_TYPE_SIZE],
        /// Absolute offset of the box.
        offset: u64,
        /// How many bytes past its last field the box carried.
        carried: u64,
    },
    /// A top-level box declared a size the input cannot hold; the walk
    /// skipped forward to the next box header it could validate.
    Resynchronised {
        /// Absolute offset of the box whose size was impossible.
        offset: u64,
    },
    /// A header the walk needs was missing or unreadable and a default was
    /// synthesized so the rest of the file could still be read.
    SynthesizedBox {
        /// The four-CC of the box that was synthesized.
        box_type: [u8; BOX_TYPE_SIZE],
        /// Absolute offset at which it was expected.
        offset: u64,
    },
    /// A top-level box the caller asked to carry for a rewrite would take the
    /// carried bytes past [`Limits::max_carried_box_bytes`]; it was not
    /// kept, so a rewrite from the plan leaves it out.
    CarryBudgetExceeded {
        /// The four-CC of the box.
        box_type: [u8; BOX_TYPE_SIZE],
        /// Absolute offset of the box.
        offset: u64,
        /// The box's size in the file.
        size: u64,
    },
    /// A box that is not needed to locate samples was in a form the crate
    /// cannot reproduce. It is kept opaque in its own position, byte-exact,
    /// and reading continues.
    UnrepresentableBox {
        /// The four-CC of the box.
        box_type: [u8; BOX_TYPE_SIZE],
        /// Absolute offset of the box.
        offset: u64,
        /// The class of fault the typed parse reported.
        reason: crate::error::OpaqueReason,
    },
}

impl Warning {
    /// The warning's stable label.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::ClampedBox { .. } => "clamped-box",
            Self::UnparseableSampleEntry { .. } => "unparseable-sample-entry",
            Self::WaveWithoutEsds { .. } => "wave-without-esds",
            Self::UncompressedYCbCrExtensionMissing { .. } => {
                "uncompressed-ycbcr-extension-missing"
            }
            Self::ChannelLayoutTruncated { .. } => "channel-layout-truncated",
            Self::ZeroMovieTimescale { .. } => "zero-movie-timescale",
            Self::TruncatedMdat { .. } => "truncated-mdat",
            Self::TruncatedFragment { .. } => "truncated-fragment",
            Self::FragmentDataBehindPosition { .. } => "fragment-data-behind-position",
            Self::MalformedFragment { .. } => "malformed-fragment",
            Self::TrailingBytes { .. } => "trailing-bytes",
            Self::Resynchronised { .. } => "resynchronised",
            Self::SynthesizedBox { .. } => "synthesized-box",
            Self::CarryBudgetExceeded { .. } => "carry-budget-exceeded",
            Self::UnrepresentableBox { .. } => "unrepresentable-box",
            Self::UndeclaredTrack { .. } => "undeclared-track",
            Self::DecodeTimeRegressed { .. } => "decode-time-regressed",
            Self::RepeatedTrackFragment { .. } => "repeated-track-fragment",
            Self::KeyIndexWidthUnsettled { .. } => "key-index-width-unsettled",
        }
    }
}

broadcast_core::impl_spec_display!(Warning);

impl Warning {
    /// The absolute file offset the fault starts at.
    #[must_use]
    pub const fn position(&self) -> u64 {
        match self {
            Self::ClampedBox { offset, .. }
            | Self::UnparseableSampleEntry { offset, .. }
            | Self::WaveWithoutEsds { offset }
            | Self::UncompressedYCbCrExtensionMissing { offset, .. }
            | Self::ChannelLayoutTruncated { offset, .. }
            | Self::ZeroMovieTimescale { offset }
            | Self::TruncatedMdat { offset }
            | Self::TruncatedFragment { offset }
            | Self::MalformedFragment { offset }
            | Self::FragmentDataBehindPosition { offset }
            | Self::TrailingBytes { offset, .. }
            | Self::Resynchronised { offset }
            | Self::SynthesizedBox { offset, .. }
            | Self::CarryBudgetExceeded { offset, .. }
            | Self::UnrepresentableBox { offset, .. }
            | Self::UndeclaredTrack { offset, .. }
            | Self::DecodeTimeRegressed { offset, .. }
            | Self::RepeatedTrackFragment { offset, .. }
            | Self::KeyIndexWidthUnsettled { offset } => *offset,
        }
    }
}

/// One step of the reader state machine.
#[derive(Debug)]
#[non_exhaustive]
pub enum Step<'a> {
    /// Supply exactly this range with [`Reader::supply`].
    Need(ByteRange),
    /// Every track of the movie, in `moov` order. Emitted once.
    Tracks(&'a [TrackInfo]),
    /// The movie's and each track's typed metadata. Emitted once, after
    /// [`Step::Tracks`], only when the file carries `udta` or `meta`.
    Metadata(&'a MovieMetadata),
    /// A fragment's samples follow.
    Fragment(FragmentInfo),
    /// One sample descriptor, in the configured order.
    Sample(SampleRef),
    /// Content the reader skipped, or a fault it tolerated: the workspace's
    /// one report, never a silent skip.
    Damage(broadcast_core::damage::Damage),
    /// No more steps.
    Done,
}

/// Where a resynchronisation scan has reached.
///
/// After a top-level box declares a size the input cannot hold, the walk looks
/// forward for the next header it can validate: the damaged box's offset, the
/// next byte to examine, and the bound the caller set.
#[derive(Debug, Clone, Copy)]
struct Scan {
    damaged: u64,
    cursor: u64,
    limit: u64,
}

/// The outstanding byte demand.
#[derive(Debug, Clone, Copy)]
enum Pending {
    Header(ByteRange),
    Ftyp(ByteRange),
    Moov(ByteRange),
    Moof(ByteRange),
    Index(ByteRange),
    Subsegment(ByteRange),
    MfraTrailer(ByteRange),
    Mfra(ByteRange),
    MfraForm(ByteRange),
    TopLevel(ByteRange),
    Scan(ByteRange),
    Imda { head: ByteRange, payload_end: u64 },
}

impl Pending {
    fn range(&self) -> ByteRange {
        match self {
            Self::Header(range)
            | Self::Ftyp(range)
            | Self::Moov(range)
            | Self::Moof(range)
            | Self::Index(range)
            | Self::Subsegment(range)
            | Self::MfraTrailer(range)
            | Self::Mfra(range)
            | Self::MfraForm(range)
            | Self::Scan(range)
            | Self::TopLevel(range) => *range,
            Self::Imda { head, .. } => *head,
        }
    }
}

/// One track's cursor and the `moov` track index it was built from.
#[derive(Debug, Clone)]
struct CursorSlot {
    track_index: usize,
    state: CursorState,
}

/// A raw `stsd` entry taken from the supplied `moov` bytes.
struct RawEntry {
    fourcc: [u8; BOX_TYPE_SIZE],
    body: Vec<u8>,
    offset: u64,
}

/// One protected track's `tenc` defaults, resolved from the `sinf` of its
/// sample entry (Common Encryption, de facto), and the `seig` groups of its `stbl`
/// that replace them per run of samples.
#[derive(Debug, Clone)]
struct TrackCrypto {
    tenc: Option<TrackEncryptionBox>,
    groups: Option<crate::seig::KeyGroups>,
}

impl TrackCrypto {
    /// The IV width of a sample no `seig` group covers: the `tenc` default,
    /// 0 for a track that states none (its keys all come from `seig` groups).
    fn default_iv_size(&self) -> u8 {
        self.tenc
            .as_ref()
            .map_or(0, |tenc| tenc.default_per_sample_iv_size)
    }
}

/// The `moof` being read, with the `mdat` payload ranges its runs may address.
///
/// `mdats` starts with the payload of the `mdat` just before the `moof`
/// (seekable source only): `base_data_offset` is an absolute file offset
/// (ISO/IEC 14496-12:2026 §8.8.7), so a fragment may carry its data ahead of
/// itself. `preceding` counts those leading entries, so whether the
/// fragment's own following `mdat` has arrived stays a separate question.
#[derive(Debug)]
struct FragmentState {
    offset: u64,
    range: ByteRange,
    moof: Option<MovieFragmentBox>,
    mdats: Vec<MdatRange>,
    preceding: usize,
    tried_preceding: bool,
    tried_mdats: usize,
    before: Vec<crate::box_support::OpaqueBox>,
    before_split: usize,
    layout: Option<crate::frag_layout::FragmentLayout>,
}

impl FragmentState {
    /// Whether an `mdat` after the `moof` has arrived.
    fn has_following_mdat(&self) -> bool {
        self.mdats.len() > self.preceding
    }

    /// Whether an `mdat` has arrived since the runs were last tried, so a
    /// retry can resolve something it could not before.
    fn has_new_mdat(&self) -> bool {
        self.has_following_mdat() && self.mdats.len() > self.tried_mdats
    }

    /// Whether the runs should be tried against the preceding `mdat` alone:
    /// once, before any following `mdat` arrives.
    fn try_preceding(&mut self) -> bool {
        let first = self.preceding > 0 && !self.tried_preceding;
        self.tried_preceding = true;
        first
    }
}

/// A `sidx` found in the walk, with the byte offset its `first_offset` is
/// measured from (the first byte after the box, §8.14.3).
#[derive(Debug)]
struct SegmentIndex {
    index: SegmentIndexBox,
    anchor: u64,
}

/// Where a fragmented seek is in its byte-driven search for an index.
#[derive(Debug, Clone, Copy)]
enum SeekPhase {
    /// Walking headers for a `sidx` that precedes the fragments.
    Scanning,
    /// Waiting for the trailing `mfro` bytes at the end of the file.
    Trailer,
    /// Waiting for the `mfra` box the `mfro` pointed at.
    Mfra,
}

/// A seek that needs index bytes before it can move the walk.
#[derive(Debug, Clone, Copy)]
struct SeekRequest {
    track: TrackId,
    decode_time: u64,
    phase: SeekPhase,
    /// A nested index is followed only to an offset at or past this one, so a
    /// reference loop cannot hold the walk.
    floor: u64,
    /// The end of the farthest-reaching index of the track seen so far: where
    /// the next index starts when a fragment is met inside the indexed span.
    resume: Option<u64>,
    /// The last reference of the latest index of the track seen: where the
    /// seek lands when the time lies past everything indexed.
    tail: Option<IndexEntry>,
    /// Take the last reference of an index the time lies past.
    clamp: bool,
}

/// One reference of a `sidx`: the box it names and whether that box is a
/// nested index (`reference_type` 1) rather than a `moof`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct IndexEntry {
    offset: u64,
    nested: bool,
}

/// Where a time falls among one index's references.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Located {
    Covers(IndexEntry),
    Before(IndexEntry),
    After(IndexEntry),
    Empty,
}

/// One owned step of a resolved fragment, so handing it out does not keep the
/// reader borrowed.
#[derive(Debug)]
enum FragmentStep {
    Fragment(FragmentInfo),
    Sample(SampleRef),
}

/// One fragment resolved against the `mdat` payloads located so far, before
/// the reader's per-track cursors are advanced.
#[derive(Debug)]
struct ResolvedFragment {
    info: FragmentInfo,
    samples: Vec<SampleRef>,
    truncated: bool,
    /// A `senc` with multi-key entries matched neither key index width.
    key_index_width_unsettled: bool,
    /// Per track: the `moov` track index, the decode time after the fragment
    /// and the sample count after it.
    cursors: Vec<(usize, u64, u32)>,
    /// A `tfdt` that states a time before the track's running time: the
    /// track, the stated time and the running time.
    regressions: Vec<(TrackId, u64, u64)>,
    /// Tracks the `moof` carries more than one `traf` for.
    repeated: Vec<TrackId>,
}

/// What the walk does with a fragment whose runs do not all resolve inside the
/// `mdat` payloads located so far.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Unresolved {
    /// A `mdat` later in the file may still hold the data: leave the fragment
    /// pending and keep walking.
    Keep,
    /// Nothing more can arrive for it, so the resolver's own error is the
    /// caller's.
    Fail,
}

/// A fragment whose samples are resolved and waiting to be handed out.
#[derive(Debug)]
struct ReadyFragment {
    info: FragmentInfo,
    prelude: Vec<FragmentPrelude>,
    samples: Vec<SampleRef>,
    next: usize,
    emitted: bool,
}

/// The sans-IO MP4 reader. See the [module docs](self).
///
/// # What is structural, and what degrades
///
/// A box is **structural** when the samples cannot be located without it. Such
/// a box is read strictly: a declared count or size that runs past the box, a
/// FullBox version the crate does not model, or a header a size cannot hold is
/// a typed error. Bytes a structural box carries past its last declared field
/// are not an error: they are kept verbatim and written back, and reported in
/// [`Mode::Permissive`] as [`Warning::TrailingBytes`].
///
/// | Where | Structural (strict) | Degrades to raw carriage |
/// |---|---|---|
/// | top level | `ftyp`, `moov`, `moof`, `mdat`, `sidx`, `ssix`, `mfra` | any other box |
/// | `moov` | `mvhd`, `trak`, `mvex` | `udta`, `meta` and their typed atoms |
/// | `trak` | `tkhd`, `mdia` | `edts`/`elst`, `trgr`, `udta`/`meta` atoms |
/// | `mdia` | `mdhd`, `hdlr`, `minf` | `elng` |
/// | `minf` | `dinf`/`dref`, `stbl` | `vmhd`, `smhd`, `nmhd`, `hmhd`, `vvhd`, `gmhd` |
/// | `stbl` | `stsd`, `stts`, `ctts`, `stsc`, `stsz`/`stz2`, `stco`/`co64`, `stss`, `sdtp`, `stdp`, `padb` | a known four-CC whose parse fails (kept as `StblChild::Opaque`) |
/// | `moof` | `mfhd`, `tfhd`, `tfdt`, `trun` | a `traf` child the crate does not type |
/// | sample entry | the fixed entry fields and the codec config box | every other child, typed on demand |
///
/// A degraded box keeps its bytes, its four-CC and its position, so a rewrite
/// stays byte-exact; in [`Mode::Permissive`] it is reported as
/// [`Warning::UnrepresentableBox`] naming the box, its offset and the kind of
/// fault. A sample entry whose known four-CC fails additionally keeps the
/// parser's message in [`SampleEntryInfo::error`](crate::reader::SampleEntryInfo)
/// and is reported as [`Warning::UnparseableSampleEntry`].
///
/// # What is an error
///
/// Best effort is the default ([`Mode::Permissive`]): a fault that still
/// leaves media addressable is carried and published as a
/// [`Damage`](broadcast_core::damage::Damage) through [`Step::Damage`], and the
/// caller's
/// [`DamagePolicy`](broadcast_core::damage::DamagePolicy) decides whether that
/// report also stops the read. What is left as an [`Error`] is what no reader
/// can play past:
///
/// - no `moov` and no `moof` in a file that carries media: there is no track
///   table at all;
/// - a `moov` that states no track (a `trak` that cannot be read, such as one
///   whose `mdhd` timescale is 0 so none of its sample times mean anything, is
///   dropped and reported as [`DamageKind::TrackDropped`](broadcast_core::damage::DamageKind::TrackDropped)
///   instead, even when it was the only one);
/// - a still image, or a file of type declarations alone, is not this reader's:
///   it finishes with [`Step::Done`];
/// - a caller's [`Limits`] cap, which binds in both modes;
/// - a fault of the caller's own making: [`Error::SupplyMismatch`], a backward
///   seek over a [`Source::ForwardOnly`] input, or `supply` before a `step`;
/// - [`Error::Damage`], raised only because the caller's policy asked to stop.
///
/// Everything else — a sample table whose counts disagree, an extent outside
/// the file, a cut fragment, a track whose description cannot be read, a
/// damaged `stss`/`ctts`/`sdtp`/edit list, a missing or zero header duration, a
/// zero track timescale on a track with samples — costs only what it breaks
/// and is reported. [`Mode::Strict`] is the opt-in that refuses each of them
/// instead, for a validator.
#[derive(Debug)]
pub struct Reader {
    config: ReaderConfig,
    pending: Option<Pending>,
    pos: u64,
    highest_requested: u64,
    saw_mdat: bool,
    saw_moof: bool,
    saw_file_meta: bool,
    movie: Option<MovieBox>,
    brand: Option<FileTypeBox>,
    extended_type: Option<crate::segments::ExtendedTypeBox>,
    original_type: Option<crate::segments::OriginalFileTypeBox>,
    bootstrap_info: Option<crate::adobe::BootstrapInfoBox>,
    fragment_random_access: Option<crate::adobe::FragmentRandomAccessBox>,
    pending_prelude: Vec<FragmentPrelude>,
    identified_media: Vec<IdentifiedMediaData>,
    sample_references: Vec<Vec<DataReferenceBase>>,
    warnings: Vec<Warning>,
    reports: VecDeque<broadcast_core::damage::Damage>,
    deferred_warning: Option<Warning>,
    scan: Option<Scan>,
    mdat_truncation_reported: bool,
    fragment_truncation_reported: bool,
    tracks: Vec<TrackInfo>,
    cursors: Vec<CursorSlot>,
    emitted_tracks: bool,
    metadata: Option<MovieMetadata>,
    emitted_metadata: bool,
    done: bool,
    fragmented: bool,
    trex: Vec<TrackExtendsBox>,
    crypto: Vec<Option<TrackCrypto>>,
    progressive_iv_sizes: Vec<Option<u8>>,
    decode_times: Vec<u64>,
    /// Per track: whether a fragment has played since the walk was last
    /// repositioned, so its running decode time means something.
    played: Vec<bool>,
    sample_counts: Vec<u32>,
    fragments: VecDeque<FragmentState>,
    top_level: Vec<TopLevelBox>,
    carried_bytes: u64,
    ready: Option<ReadyFragment>,
    ready_queue: alloc::collections::VecDeque<ReadyFragment>,
    last_fragment: Option<(u64, Vec<SampleRef>)>,
    open_box: Option<ByteRange>,
    indexes: Vec<SegmentIndex>,
    index: crate::frag_layout::FragmentIndex,
    sidx_count: usize,
    first_sidx: Option<OpaqueBox>,
    first_ssix: Option<OpaqueBox>,
    last_ssix_offset: Option<u64>,
    seen_sidx_times: Vec<u64>,
    seen_sidx_offsets: Vec<u64>,
    between: Vec<crate::box_support::OpaqueBox>,
    pre_moov_between: usize,
    between_at_mdat: usize,
    media_lead: Option<ByteRange>,
    leading_mdats: Option<ByteRange>,
    first_chunk: Option<u64>,
    mdat_header: crate::plan::MdatHeaderForm,
    mdats: Vec<crate::plan::MdatSpan>,
    mdat_layout_warned: bool,
    track_fragments: Vec<u64>,
    last_mdat: Option<MdatRange>,
    earlier_mdats: alloc::collections::VecDeque<MdatRange>,
    behind_claimed: u64,
    subsegment_index: Option<crate::index_boxes::SubsegmentIndexBox>,
    level_assignment: Option<crate::index_boxes::LevelAssignmentBox>,
    seek: Option<SeekRequest>,
    #[cfg(feature = "scan-counters")]
    bytes_requested: u64,
    #[cfg(feature = "scan-counters")]
    fragment_resolutions: usize,
}

impl Reader {
    /// Create a reader. It issues its first [`Step::Need`] from the first
    /// [`Reader::step`].
    #[must_use]
    pub fn new(config: ReaderConfig) -> Self {
        Self {
            config,
            pending: None,
            pos: 0,
            highest_requested: 0,
            saw_mdat: false,
            saw_moof: false,
            saw_file_meta: false,
            movie: None,
            brand: None,
            extended_type: None,
            original_type: None,
            bootstrap_info: None,
            fragment_random_access: None,
            pending_prelude: Vec::new(),
            identified_media: Vec::new(),
            sample_references: Vec::new(),
            warnings: Vec::new(),
            reports: VecDeque::new(),
            deferred_warning: None,
            scan: None,
            mdat_truncation_reported: false,
            fragment_truncation_reported: false,
            tracks: Vec::new(),
            cursors: Vec::new(),
            emitted_tracks: false,
            metadata: None,
            emitted_metadata: false,
            done: false,
            fragmented: false,
            trex: Vec::new(),
            crypto: Vec::new(),
            progressive_iv_sizes: Vec::new(),
            decode_times: Vec::new(),
            played: Vec::new(),
            sample_counts: Vec::new(),
            fragments: VecDeque::new(),
            top_level: Vec::new(),
            carried_bytes: 0,
            ready: None,
            ready_queue: alloc::collections::VecDeque::new(),
            last_fragment: None,
            open_box: None,
            indexes: Vec::new(),
            index: crate::frag_layout::FragmentIndex::default(),
            sidx_count: 0,
            first_sidx: None,
            first_ssix: None,
            last_ssix_offset: None,
            seen_sidx_times: Vec::new(),
            seen_sidx_offsets: Vec::new(),
            between: Vec::new(),
            pre_moov_between: 0,
            between_at_mdat: 0,
            media_lead: None,
            leading_mdats: None,
            first_chunk: None,
            mdat_header: crate::plan::MdatHeaderForm::Compact,
            mdats: Vec::new(),
            mdat_layout_warned: false,
            track_fragments: Vec::new(),
            last_mdat: None,
            earlier_mdats: alloc::collections::VecDeque::new(),
            behind_claimed: 0,
            subsegment_index: None,
            level_assignment: None,
            seek: None,
            #[cfg(feature = "scan-counters")]
            bytes_requested: 0,
            #[cfg(feature = "scan-counters")]
            fragment_resolutions: 0,
        }
    }

    /// Supply the outstanding [`Step::Need`] range.
    ///
    /// `offset` must equal the requested offset and `bytes` may not be longer
    /// than the requested range; a shorter supply means the input ended there.
    pub fn supply(&mut self, offset: u64, bytes: &[u8]) -> Result<()> {
        let Some(pending) = self.pending.take() else {
            return Err(Error::InvalidInput("supply without an outstanding need"));
        };
        let expected = pending.range();
        let got = ByteRange::new(offset, u64::try_from(bytes.len()).unwrap_or(u64::MAX));
        if offset != expected.offset() || got.len() > expected.len() {
            self.pending = Some(pending);
            return Err(Error::SupplyMismatch { expected, got });
        }
        #[cfg(feature = "scan-counters")]
        {
            self.bytes_requested = self.bytes_requested.saturating_add(got.len());
        }
        match pending {
            Pending::Header(range) => self.accept_header(range, bytes),
            Pending::Ftyp(range) => self.accept_ftyp(range, bytes),
            Pending::Moov(range) => self.accept_moov(range, bytes),
            Pending::Moof(_) => self.accept_moof(bytes),
            Pending::Index(range) => self.accept_index(range, bytes),
            Pending::Subsegment(range) => self.accept_subsegment(range, bytes),
            Pending::MfraTrailer(_) => self.accept_mfra_trailer(bytes),
            Pending::Mfra(range) => self.accept_mfra(range, bytes),
            Pending::MfraForm(range) => self.accept_mfra_form(range, bytes),
            Pending::TopLevel(range) => self.accept_top_level(range, bytes),
            Pending::Scan(range) => self.accept_scan(range, bytes),
            Pending::Imda { head, payload_end } => {
                match crate::segments::IdentifiedMediaDataBox::parse_identification(bytes) {
                    Ok(identification) => {
                        self.tag_imda(head.offset(), identification);
                        self.accept_imda(head.offset(), payload_end, identification);
                        Ok(())
                    }
                    Err(err) => self.skip_faulty(crate::segments::IMDA, head, err),
                }
            }
        }
    }

    /// Record the input's total length, once the caller learns it.
    ///
    /// A range-reading caller knows the length from the first response (an
    /// HTTP `Content-Range`, say), not when it builds the config. A box of
    /// size 0 and a box that claims bytes past the end both need it, so
    /// setting it as soon as it is known is what lets a truncated input be
    /// reported as truncated.
    pub fn set_total_len(&mut self, total_len: u64) {
        self.config.total_len = Some(total_len);
    }

    /// Bytes the reader has asked the caller to supply, under the
    /// `scan-counters` feature.
    #[cfg(feature = "scan-counters")]
    #[must_use]
    pub fn bytes_requested(&self) -> u64 {
        self.bytes_requested
    }

    /// Seek to the last sync sample at or before `decode_time`, expressed in
    /// `track`'s timescale.
    ///
    /// A progressive file seeks every track's cursor through its `stss`
    /// (§8.6.2). A fragmented file positions the walk on the fragment holding
    /// the time, using the `sidx` boxes seen before the fragments (§8.14.3: the
    /// time is converted into each index's timescale, nested indexes are
    /// followed, and one index per fragment is walked index by index) or, failing
    /// that, the trailing `mfra` reached through its `mfro` (§8.8.9-§8.8.11);
    /// a file with neither is [`Error::NoIndex`]. When index bytes must be read
    /// first, this returns with a [`Step::Need`] outstanding and the next
    /// material step is the [`Step::Fragment`] containing the time.
    pub fn seek_to(&mut self, track: TrackId, decode_time: u64) -> Result<()> {
        if self.movie.is_none() {
            return Err(Error::InvalidInput("seek before moov is parsed"));
        }
        let named = self
            .tracks
            .iter()
            .position(|info| info.track_id == track)
            .ok_or(Error::InvalidInput("unknown track"))?;
        if self.fragmented {
            return self.seek_fragmented(track, decode_time);
        }
        let movie = self
            .movie
            .as_ref()
            .ok_or(Error::InvalidInput("seek before moov is parsed"))?;
        let from_timescale = self.tracks[named].timescale;
        for slot in &mut self.cursors {
            let info = self
                .tracks
                .get(slot.track_index)
                .ok_or(Error::InvalidInput("unknown track"))?;
            let target = rescale_u64(decode_time, from_timescale, info.timescale, Rounding::Floor);
            let trak = movie
                .tracks
                .get(slot.track_index)
                .ok_or(Error::UnexpectedBox { expected: "trak" })?;
            let stbl = sample_table(trak).ok_or(Error::NoIndex {
                track: info.track_id,
            })?;
            slot.state.seek_sync(stbl, target)?;
        }
        self.done = false;
        Ok(())
    }

    /// Declare that the bytes supplied so far end one self-contained unit of
    /// sequential input: a media segment. A unit boundary also ends the
    /// continuity a `tfdt` regression is measured against.
    ///
    /// `unit_end` is the absolute offset one past the unit's last byte, the
    /// caller's running sequential position. A top-level box whose declared end
    /// lies past it is dropped. In [`Mode::Permissive`] the cut fragment's
    /// samples wholly inside the unit stay available and a
    /// [`Warning::TruncatedFragment`] follows them; in [`Mode::Strict`] the
    /// truncation is the typed error. The `moov` and its track state, the
    /// `trex` defaults and the running decode time are kept, and the top-level
    /// walk resumes at `unit_end`, so the next segment is read from its first
    /// byte. A unit that ended on a box boundary produces no step.
    pub fn end_of_unit(&mut self, unit_end: u64) -> Result<()> {
        let ends_past = |range: &ByteRange| range.end().is_none_or(|end| end > unit_end);
        let overrun = self.open_box.as_ref().is_some_and(ends_past);
        let samples_overrun =
            self.ready
                .as_ref()
                .is_some_and(|ready| ready.samples.iter().any(|sample| extent(sample) > unit_end))
                || self.last_fragment.as_ref().is_some_and(|(_, samples)| {
                    samples.iter().any(|sample| extent(sample) > unit_end)
                });
        let truncated = overrun || samples_overrun;
        // A prelude box left at a unit's end precedes no fragment of it.
        self.pending_prelude.clear();
        if truncated && !self.tolerated() {
            let (start, len) = match self.open_box.filter(ends_past) {
                Some(range) => (range.offset(), range.len()),
                None => (unit_end, 0),
            };
            return Err(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort::new(
                    usize::try_from(len).unwrap_or(usize::MAX),
                    usize::try_from(unit_end.saturating_sub(start)).unwrap_or(usize::MAX),
                    "top-level box body",
                ),
            ));
        }
        self.played.iter_mut().for_each(|played| *played = false);
        if let Some(ready) = self.ready.take() {
            self.retime_after_cut(&ready.samples, unit_end)?;
            let emitted = ready.next;
            let samples: Vec<SampleRef> = ready
                .samples
                .into_iter()
                .enumerate()
                .filter(|(index, sample)| *index < emitted || extent(sample) <= unit_end)
                .map(|(_, sample)| sample)
                .collect();
            let kept = samples.len();
            if !ready.emitted || emitted < kept {
                self.ready = Some(ReadyFragment {
                    info: ready.info,
                    prelude: ready.prelude,
                    samples,
                    next: emitted.min(kept),
                    emitted: ready.emitted,
                });
            } else {
                self.last_fragment = Some((ready.info.moof.offset(), samples));
            }
        } else if let Some((offset, samples)) = self.last_fragment.take() {
            self.retime_after_cut(&samples, unit_end)?;
            self.last_fragment = Some((offset, samples));
        }
        if truncated {
            self.deferred_warning = Some(Warning::TruncatedFragment {
                offset: self
                    .fragments
                    .front()
                    .map(|fragment| fragment.offset)
                    .or_else(|| self.ready.as_ref().map(|ready| ready.info.moof.offset()))
                    .or_else(|| self.last_fragment.as_ref().map(|(offset, _)| *offset))
                    .unwrap_or(unit_end),
            });
        }
        self.fragments.clear();
        self.open_box = None;
        self.last_fragment = None;
        self.between.clear();
        self.last_mdat = None;
        self.earlier_mdats.clear();
        self.pending = None;
        self.pos = unit_end;
        self.highest_requested = unit_end;
        self.done = false;
        Ok(())
    }

    /// Recompute each track's running decode time and sample count from the
    /// samples that survive a cut, so a following fragment without `tfdt`
    /// continues from the last kept sample rather than from a dropped one.
    fn retime_after_cut(&mut self, samples: &[SampleRef], unit_end: u64) -> Result<()> {
        let mut base: Vec<(usize, u64, u32)> = Vec::new();
        let mut advanced: Vec<(usize, u64, u32)> = Vec::new();
        for sample in samples {
            let Some(index) = self
                .tracks
                .iter()
                .position(|info| info.track_id == sample.track)
            else {
                continue;
            };
            match base.iter_mut().find(|slot| slot.0 == index) {
                Some(slot) => {
                    slot.1 = slot.1.min(sample.decode_time);
                    slot.2 = slot.2.min(sample.index);
                }
                None => base.push((index, sample.decode_time, sample.index)),
            }
            if extent(sample) <= unit_end {
                let Some(decode_time) = sample.decode_time.checked_add(u64::from(sample.duration))
                else {
                    if !self.tolerated() {
                        return Err(Error::ArithmeticOverflow {
                            what: WHAT_DECODE_TIME_OVERFLOW,
                        });
                    }
                    self.reports
                        .push_back(overflow_damage(WHAT_DECODE_TIME_OVERFLOW, *b"trun"));
                    continue;
                };
                let count = sample.index.saturating_add(1);
                match advanced.iter_mut().find(|slot| slot.0 == index) {
                    Some(slot) => {
                        slot.1 = decode_time;
                        slot.2 = count;
                    }
                    None => advanced.push((index, decode_time, count)),
                }
            }
        }
        for (index, decode_time, count) in base {
            self.decode_times[index] = decode_time;
            self.sample_counts[index] = count;
        }
        for (index, decode_time, count) in advanced {
            self.decode_times[index] = decode_time;
            self.sample_counts[index] = count;
        }
        Ok(())
    }

    /// The file's extended type declarations (`etyp`, §5.3.2), once the walk
    /// has passed one.
    #[must_use]
    pub fn extended_types(&self) -> Option<&crate::segments::ExtendedTypeBox> {
        self.extended_type.as_ref()
    }

    /// The original file type (`otyp`, §8.16.5), once the walk has passed one.
    #[must_use]
    pub fn original_type(&self) -> Option<&crate::segments::OriginalFileTypeBox> {
        self.original_type.as_ref()
    }

    /// The latest Adobe bootstrap info box (`abst`, F4V 10.1 2.11.2) the walk
    /// has passed at the top level.
    #[must_use]
    pub fn bootstrap_info(&self) -> Option<&crate::adobe::BootstrapInfoBox> {
        self.bootstrap_info.as_ref()
    }

    /// The latest Adobe fragment random access box (`afra`, F4V 10.1 2.11.1)
    /// the walk has passed at the top level.
    #[must_use]
    pub fn fragment_random_access(&self) -> Option<&crate::adobe::FragmentRandomAccessBox> {
        self.fragment_random_access.as_ref()
    }

    /// The `evti`/`wmpi` boxes read since the last fragment was resolved, in
    /// file order; they become the next fragment's
    /// [`fragment_prelude`](Self::fragment_prelude).
    #[must_use]
    pub fn pending_prelude(&self) -> &[FragmentPrelude] {
        &self.pending_prelude
    }

    /// The `evti`/`wmpi` boxes that preceded the fragment the last
    /// [`Step::Fragment`] reported, in file order. Valid while that
    /// fragment's samples are stepped out; empty when no fragment is current.
    ///
    /// The boxes read since the previous fragment was resolved all go to the
    /// next one resolved, so when several `moof`s share one `mdat` they land
    /// on the first. A seek lands on the target `moof` itself, so a fragment
    /// reached by a seek reports no prelude.
    #[must_use]
    pub fn fragment_prelude(&self) -> &[FragmentPrelude] {
        self.ready
            .as_ref()
            .map_or(&[], |ready| ready.prelude.as_slice())
    }

    /// Fragment resolutions attempted so far (test instrumentation only).
    #[cfg(feature = "scan-counters")]
    #[doc(hidden)]
    #[must_use]
    pub fn fragment_resolutions(&self) -> usize {
        self.fragment_resolutions
    }

    /// Every identified media data box (`imda`, §8.1.4) located before the
    /// first `moof`, with its identifier and payload byte range: a
    /// progressive sample's `imdt` reference resolves against them. Once a
    /// fragment starts the list is released and no later `imda` is kept.
    #[must_use]
    pub fn identified_media(&self) -> &[IdentifiedMediaData] {
        &self.identified_media
    }

    /// The data reference entry (`dref`, ISO/IEC 14496-12:2026 §8.7.2) the
    /// sample entry `description_index` (one-based) of `track` names, once
    /// `moov` is parsed: for a [`SampleLocation::External`] sample, the
    /// `url `/`urn ` entry whose location names the file its data is in.
    #[must_use]
    pub fn data_entry(
        &self,
        track: TrackId,
        description_index: u32,
    ) -> Option<&crate::init_segment::DataEntry> {
        let info = self.tracks.iter().find(|info| info.track_id == track)?;
        let entry = info
            .entries
            .get(usize::try_from(description_index.checked_sub(1)?).ok()?)?;
        let index = usize::from(entry_data_reference_index(&entry.body)).checked_sub(1)?;
        self.movie
            .as_ref()?
            .tracks
            .iter()
            .find(|trak| trak.tkhd.track_id == track)?
            .mdia
            .as_ref()?
            .minf
            .as_ref()?
            .dinf
            .as_ref()?
            .dref
            .as_ref()?
            .entries
            .get(index)
    }

    /// The movie's declared whole duration (`mehd.fragment_duration`,
    /// §8.8.2), in the movie timescale, once `moov` is parsed.
    #[must_use]
    pub fn fragment_duration(&self) -> Option<u64> {
        self.movie
            .as_ref()?
            .mvex
            .as_ref()?
            .mehd
            .as_ref()
            .map(crate::init_segment::MovieExtendsHeaderBox::fragment_duration)
    }

    /// The file's `ftyp` brand box, when the file carries one.
    ///
    /// A QuickTime `.mov` whose major brand is `qt  ` and a brandless file both
    /// read completely; this is how a caller tells them from an ISO file.
    #[must_use]
    pub fn brand(&self) -> Option<&FileTypeBox> {
        self.brand.as_ref()
    }

    /// The progressive sample plan, once `moov` is parsed.
    #[must_use]
    pub fn plan(&self) -> Option<SamplePlan<'_>> {
        self.movie.as_ref().map(|movie| {
            SamplePlan::new(
                movie,
                &self.tracks,
                self.config.total_len,
                &self.top_level,
                &self.progressive_iv_sizes,
                self.media_lead,
                self.leading_mdats,
                self.mdat_header,
                &self.mdats,
            )
        })
    }

    /// The movie timescale (`mvhd.timescale`), once `moov` is parsed (a zero
    /// one is reported and read as 1).
    #[must_use]
    pub fn movie_timescale(&self) -> Option<Timescale> {
        self.movie.as_ref().map(movie_timescale_of)
    }

    /// The forms of the index boxes around the fragments: the `sidx` that
    /// precedes them and the `mfra` that follows, as the source states them.
    ///
    /// The walk reaches both, so this is complete once [`Step::Done`] arrives.
    /// A source with neither carries the default (no index).
    #[must_use]
    pub fn fragment_index(&self) -> &crate::frag_layout::FragmentIndex {
        &self.index
    }

    /// Whether the movie is fragmented (`moov` carries `mvex`), once `moov` is
    /// parsed. `None` before the track table is known.
    #[must_use]
    pub fn is_fragmented(&self) -> Option<bool> {
        self.movie.as_ref().map(|_| self.fragmented)
    }
}

impl Reader {
    fn warn(&mut self, warning: Warning) {
        self.warnings.push(warning);
    }

    /// The next report to publish, refused by the caller's
    /// [`DamagePolicy`](broadcast_core::damage::DamagePolicy) when it says so.
    ///
    /// A report that already speaks the shared vocabulary (a sample-table
    /// defect) is published first; a walk fault converts from its typed
    /// [`Warning`].
    fn next_damage(&mut self) -> Result<Option<broadcast_core::damage::Damage>> {
        let damage = match self.reports.pop_front() {
            Some(damage) => damage,
            None => match self.next_warning() {
                Some(warning) => warning.to_damage(),
                None => return Ok(None),
            },
        };
        match self.config.damage_policy.admit(damage) {
            Ok(damage) => Ok(Some(damage)),
            Err(stop) => Err(Error::Damage(stop)),
        }
    }

    /// Publish what a track's own sample tables cost it.
    fn report_table_defects(
        &mut self,
        info: &TrackInfo,
        table_range: Option<ByteRange>,
        defects: &[crate::sample_table::SampleTableDefect],
    ) {
        for defect in defects {
            let (kind, what, severity, dropped) = match defect.kind {
                crate::sample_table::SampleTableDefectKind::Ignored => (
                    broadcast_core::damage::DamageKind::MetadataSkipped,
                    WHAT_TABLE_IGNORED,
                    broadcast_core::damage::Severity::Informational,
                    0,
                ),
                crate::sample_table::SampleTableDefectKind::SamplesDropped => (
                    broadcast_core::damage::DamageKind::MediaUnitDropped,
                    WHAT_SAMPLES_DROPPED,
                    broadcast_core::damage::Severity::Degraded,
                    defect.dropped,
                ),
                crate::sample_table::SampleTableDefectKind::KeyIndexWidthUnsettled => (
                    broadcast_core::damage::DamageKind::MetadataUninterpreted,
                    WHAT_KEY_INDEX_WIDTH_UNSETTLED,
                    broadcast_core::damage::Severity::Degraded,
                    0,
                ),
                crate::sample_table::SampleTableDefectKind::DescriptionRepaired => (
                    broadcast_core::damage::DamageKind::MetadataSkipped,
                    WHAT_DESCRIPTION_INDEX_REPAIRED,
                    broadcast_core::damage::Severity::Degraded,
                    0,
                ),
                crate::sample_table::SampleTableDefectKind::Unusable => (
                    broadcast_core::damage::DamageKind::TrackDropped,
                    WHAT_TRACK_DROPPED,
                    broadcast_core::damage::Severity::Degraded,
                    defect.dropped,
                ),
            };
            let mut damage = broadcast_core::damage::Damage::new(kind, severity, what)
                .with_fourcc(defect.fourcc)
                .with_track(info.track_id);
            if let Some(range) = table_range {
                damage = damage.with_byte_range(broadcast_core::range::ByteRange::new(
                    range.offset(),
                    range.len(),
                ));
            }
            if dropped > 0 {
                damage = damage.with_ordinal(dropped);
            }
            self.reports.push_back(damage);
        }
    }

    /// Turn the tolerant walk's notes into the faults a best-effort read
    /// reports.
    fn report_notes(&mut self, notes: Vec<crate::box_support::Note>) {
        if !self.tolerated() {
            return;
        }
        for note in notes {
            if let crate::box_support::Note::Unrepresentable {
                box_type, offset, ..
            } = note
                && box_type == *b"trak"
            {
                self.reports.push_back(track_dropped(offset));
                continue;
            }
            self.warn(match note {
                crate::box_support::Note::Missing { box_type, offset } => {
                    Warning::SynthesizedBox { box_type, offset }
                }
                crate::box_support::Note::Trailing {
                    box_type,
                    offset,
                    carried,
                } => Warning::TrailingBytes {
                    box_type,
                    offset,
                    carried: u64::try_from(carried).unwrap_or(u64::MAX),
                },
                crate::box_support::Note::Unrepresentable {
                    box_type,
                    offset,
                    reason,
                } => Warning::UnrepresentableBox {
                    box_type,
                    offset,
                    reason,
                },
            });
        }
    }

    /// Report a truncated final `mdat` once per file: the box header and a
    /// sample that runs past the input describe the same fault.
    fn warn_truncated_mdat(&mut self, offset: u64) {
        if self.mdat_truncation_reported {
            return;
        }
        self.mdat_truncation_reported = true;
        self.warn(Warning::TruncatedMdat { offset });
    }

    /// Report a cut fragment once: the truncated `mdat` header and a run that
    /// leaves its payload describe the same fault.
    fn warn_truncated_fragment(&mut self, offset: u64) {
        if self.fragment_truncation_reported {
            return;
        }
        self.fragment_truncation_reported = true;
        self.warn(Warning::TruncatedFragment { offset });
    }

    fn finish_step(&mut self) -> Result<Step<'_>> {
        for carried in core::mem::take(&mut self.between) {
            self.top_level.push(TopLevelBox {
                position: BoxPosition::AfterMdat,
                data: carried,
            });
        }
        self.done = true;
        self.report_stalled_tracks()?;
        if self.movie.is_none() && !self.saw_moof && self.saw_mdat && !self.saw_file_meta {
            // A file with media but no track table has nothing to play. A
            // still image is the item reader's, a file of type declarations
            // alone is nobody's, and neither has media to lose.
            return Err(Error::InvalidInput(
                "no moov and no moof anywhere: nothing to play",
            ));
        }
        if let Some(damage) = self.next_damage()? {
            return Ok(Step::Damage(damage));
        }
        Ok(Step::Done)
    }

    /// A progressive track whose samples were never reached (the identified
    /// media data box its sample entry addresses never turned up) has lost
    /// them: said once, and an error in strict mode.
    fn report_stalled_tracks(&mut self) -> Result<()> {
        let tolerated = self.tolerated();
        let mut lost = Vec::new();
        for slot in &mut self.cursors {
            let remaining = slot.state.stalled();
            if remaining == 0 {
                continue;
            }
            slot.state.abandon();
            if let Some(info) = self.tracks.get(slot.track_index) {
                lost.push((info.track_id, remaining));
            }
        }
        if lost.is_empty() {
            return Ok(());
        }
        if !tolerated {
            return Err(Error::InvalidInput(
                "a track's samples address media data that is not in the file",
            ));
        }
        for (track, remaining) in lost {
            self.reports.push_back(
                broadcast_core::damage::Damage::new(
                    broadcast_core::damage::DamageKind::MediaUnitDropped,
                    broadcast_core::damage::Severity::Degraded,
                    WHAT_SAMPLES_DROPPED,
                )
                .with_track(track)
                .with_ordinal(u64::from(remaining)),
            );
        }
        Ok(())
    }

    fn take_warning(&mut self) -> Option<Warning> {
        if self.warnings.is_empty() {
            return None;
        }
        Some(self.warnings.remove(0))
    }

    fn next_warning(&mut self) -> Option<Warning> {
        if self.ready.is_some() {
            return None;
        }
        self.deferred_warning.take().or_else(|| self.take_warning())
    }

    fn tolerated(&self) -> bool {
        self.config.mode == Mode::Permissive
    }

    fn seek_fragmented(&mut self, track: TrackId, decode_time: u64) -> Result<()> {
        let request = SeekRequest {
            track,
            decode_time,
            phase: SeekPhase::Scanning,
            floor: 0,
            resume: None,
            tail: None,
            clamp: false,
        };
        if let Some(entry) = self.indexed_target(&request, None)? {
            return self.follow(request, entry);
        }
        let farthest = self
            .indexes
            .iter()
            .filter(|index| index.index.reference_id == track.value())
            .filter_map(|index| span_end(index).map(|end| (end, index)))
            .max_by_key(|(end, _)| *end);
        let request = SeekRequest {
            resume: farthest.map(|(end, _)| end),
            tail: farthest.and_then(|(_, index)| last_entry(index)),
            ..request
        };
        // The indexes seen so far stop short of the time: the next index starts
        // where the farthest one ends. Without one, a `sidx` that precedes the
        // fragments has not necessarily been walked past yet.
        let resume = request
            .resume
            .filter(|end| self.config.source == Source::Seekable || *end >= self.pos);
        if let Some(end) = resume {
            self.reposition(end)?;
        }
        self.seek = Some(request);
        self.done = false;
        Ok(())
    }

    /// Move the walk onto the box a `sidx` reference names. A nested index is
    /// read next, with the seek still pending, so its own references pick the
    /// fragment.
    fn follow(&mut self, request: SeekRequest, entry: IndexEntry) -> Result<()> {
        self.reposition(entry.offset)?;
        if entry.nested {
            self.seek = Some(SeekRequest {
                phase: SeekPhase::Scanning,
                floor: entry.offset.saturating_add(1),
                ..request
            });
        }
        Ok(())
    }

    /// The reference a known index names for the time, in the track's
    /// timescale: the one whose span holds it (a `moof` over a nested index),
    /// else, when it lies between two indexes or past the last (with
    /// `clamp`), the reference before it, else the first when it precedes
    /// every index (§8.14.3).
    fn indexed_target(
        &mut self,
        request: &SeekRequest,
        extra: Option<&SegmentIndex>,
    ) -> Result<Option<IndexEntry>> {
        let track_timescale = self
            .tracks
            .iter()
            .find(|info| info.track_id == request.track)
            .ok_or(Error::NoIndex {
                track: request.track,
            })?
            .timescale;
        let mut leaf = None;
        let mut nested = None;
        let mut before: Option<IndexEntry> = None;
        let mut after: Option<IndexEntry> = None;
        let mut overflowed = false;
        {
            let indexes = &self.indexes;
            for index in indexes.iter().chain(extra) {
                if index.index.reference_id != request.track.value() {
                    continue;
                }
                let Some(timescale) = index.index.timescale else {
                    continue;
                };
                let time = rescale_u64(
                    request.decode_time,
                    track_timescale,
                    timescale,
                    Rounding::Floor,
                );
                let located = match locate_in_index(index, time) {
                    Ok(located) => located,
                    Err(err) => {
                        overflowed = true;
                        if !self.tolerated() {
                            return Err(err);
                        }
                        continue;
                    }
                };
                let located = match located {
                    Located::Covers(entry) | Located::Before(entry) | Located::After(entry)
                        if entry.nested && entry.offset < request.floor =>
                    {
                        Located::Empty
                    }
                    other => other,
                };
                match located {
                    Located::Covers(entry) if entry.nested => {
                        nested.get_or_insert(entry);
                    }
                    Located::Covers(entry) => {
                        leaf.get_or_insert(entry);
                    }
                    Located::Before(entry) => {
                        before = Some(before.map_or(entry, |held| {
                            if entry.offset < held.offset {
                                entry
                            } else {
                                held
                            }
                        }));
                    }
                    Located::After(entry) => {
                        after = Some(after.map_or(entry, |held| {
                            if entry.offset > held.offset {
                                entry
                            } else {
                                held
                            }
                        }));
                    }
                    Located::Empty => {}
                }
            }
        }
        if overflowed {
            if !self.tolerated() {
                return Err(Error::ArithmeticOverflow {
                    what: WHAT_INDEX_END_OVERFLOW,
                });
            }
            self.reports
                .push_back(overflow_damage(WHAT_INDEX_END_OVERFLOW, *b"sidx"));
        }
        Ok(leaf.or(nested).or(match (before, after) {
            (Some(_), Some(entry)) => Some(entry),
            (None, Some(entry)) if request.clamp => Some(entry),
            (Some(entry), None) => Some(entry),
            _ => None,
        }))
    }

    fn seek_phase_scanning(&self) -> bool {
        self.seek
            .is_some_and(|request| matches!(request.phase, SeekPhase::Scanning))
    }

    /// Fall back to the trailing `mfra`: needs the file length and a source
    /// that can read backwards. Without one the seek lands on the last
    /// reference of the last index seen, or is [`Error::NoIndex`] when none
    /// was. `true` when the walk was moved, `false` when `mfra` bytes are
    /// pending.
    fn seek_via_mfra(&mut self, request: SeekRequest) -> Result<bool> {
        let usable = match self.config.total_len {
            Some(total) if self.config.source == Source::Seekable && total >= MFRO_BOX_LEN => {
                Some(total)
            }
            _ => None,
        };
        let Some(total) = usable else {
            self.no_mfra(request)?;
            return Ok(true);
        };
        let range = ByteRange::new(total - MFRO_BOX_LEN, MFRO_BOX_LEN);
        self.pending = Some(Pending::MfraTrailer(range));
        self.seek = Some(SeekRequest {
            phase: SeekPhase::Trailer,
            ..request
        });
        Ok(false)
    }

    /// No `mfra` answers the seek: land on the last reference of the last
    /// index of the track seen, which is where a time past every index
    /// belongs.
    fn no_mfra(&mut self, request: SeekRequest) -> Result<()> {
        match request.tail {
            Some(entry) => self.follow(
                SeekRequest {
                    clamp: true,
                    ..request
                },
                entry,
            ),
            None => Err(Error::NoIndex {
                track: request.track,
            }),
        }
    }

    /// Move the walk to `offset`, dropping whatever was pending.
    fn reposition(&mut self, offset: u64) -> Result<()> {
        if self.config.source == Source::ForwardOnly && offset < self.pos {
            return Err(Error::InvalidInput(
                "a backward seek needs a seekable source",
            ));
        }
        self.pos = offset;
        self.highest_requested = offset;
        self.pending = None;
        self.fragments.clear();
        self.last_mdat = None;
        self.earlier_mdats.clear();
        self.ready = None;
        self.ready_queue.clear();
        self.pending_prelude.clear();
        self.last_fragment = None;
        self.deferred_warning = None;
        // Progressive samples of a hybrid file are not re-read; the seek
        // positions the fragment walk.
        self.cursors.clear();
        self.played.iter_mut().for_each(|played| *played = false);
        self.seek = None;
        self.done = false;
        Ok(())
    }

    /// A box that only locates samples failed to parse: it is skipped with its
    /// fault reported, and the walk keeps the media it does not index. Only
    /// [`Mode::Strict`] refuses it.
    fn skip_faulty(
        &mut self,
        box_type: [u8; BOX_TYPE_SIZE],
        range: ByteRange,
        err: Error,
    ) -> Result<()> {
        if !self.tolerated() {
            return Err(err);
        }
        self.warn(Warning::UnrepresentableBox {
            box_type,
            offset: range.offset(),
            reason: crate::error::OpaqueReason::of(&err),
        });
        Ok(())
    }

    fn accept_subsegment(&mut self, range: ByteRange, bytes: &[u8]) -> Result<()> {
        match crate::index_boxes::SubsegmentIndexBox::parse(bytes) {
            Ok(index) => self.subsegment_index = Some(index),
            Err(err) => self.skip_faulty(*b"ssix", range, err)?,
        }
        if self.sidx_count == 0 {
            return Ok(());
        }
        let carried = OpaqueBox::new(
            *b"ssix",
            bytes
                .get(crate::box_types::BOX_HEADER_MIN_SIZE..)
                .unwrap_or_default()
                .to_vec(),
        );
        if self
            .last_ssix_offset
            .is_some_and(|offset| offset == range.offset())
        {
            return Ok(());
        }
        self.last_ssix_offset = Some(range.offset());
        if let Some(slot) = self.index.per_fragment_index.last_mut() {
            slot.push(carried);
        } else {
            if self.index.sidx.is_some() {
                self.index.index_suffix.push(carried.clone());
            }
            self.first_ssix = Some(carried);
        }
        Ok(())
    }

    fn accept_index(&mut self, range: ByteRange, bytes: &[u8]) -> Result<()> {
        let index = match SegmentIndexBox::parse(bytes) {
            Ok(index) => index,
            Err(err) => {
                // A `sidx` indexes fragments; it is not needed to play them,
                // and the walk finds them without it.
                self.skip_faulty(*b"sidx", range, err)?;
                return Ok(());
            }
        };
        let Some(timescale) = index.timescale else {
            self.skip_faulty(*b"sidx", range, zero_timescale())?;
            return Ok(());
        };
        if self.tolerated() && !index.trailing().is_empty() {
            self.warn(Warning::TrailingBytes {
                box_type: *b"sidx",
                offset: range.offset(),
                carried: u64::try_from(index.trailing().len()).unwrap_or(u64::MAX),
            });
        }
        let carried = OpaqueBox::new(
            *b"sidx",
            bytes
                .get(crate::box_types::BOX_HEADER_MIN_SIZE..)
                .unwrap_or_default()
                .to_vec(),
        );
        let repeated = self.seen_sidx_offsets.contains(&range.offset());
        self.seen_sidx_offsets.push(range.offset());
        let repeated = repeated
            || self
                .seen_sidx_times
                .contains(&index.earliest_presentation_time)
            || self
                .index
                .per_fragment_index
                .iter()
                .any(|slot| slot.first().is_some_and(|first| first.data == carried.data));
        self.seen_sidx_times.push(index.earliest_presentation_time);
        if self.sidx_count > 0 && !repeated {
            if self.index.per_fragment_index.len() < self.config.limits.max_remembered_indexes {
                if self.index.sidx.is_some() {
                    self.index.sidx = None;
                    let mut first_boxes = Vec::new();
                    if let Some(first) = self.first_sidx.take() {
                        first_boxes.push(first);
                    }
                    if let Some(first) = self.first_ssix.take() {
                        first_boxes.push(first);
                    }
                    self.index.per_fragment_index.push(first_boxes);
                    self.index.index_prefix.clear();
                    self.index.index_suffix.clear();
                }
                if self
                    .index
                    .per_fragment_index
                    .last()
                    .is_some_and(|slot| slot.len() == 1)
                {
                    if let Some(slot) = self.index.per_fragment_index.last_mut() {
                        slot[0] = carried.clone();
                    }
                } else {
                    self.index
                        .per_fragment_index
                        .push(alloc::vec![carried.clone()]);
                }
            } else {
                self.warn(Warning::CarryBudgetExceeded {
                    box_type: *b"sidx",
                    offset: range.offset(),
                    size: bytes.len() as u64,
                });
            }
        }
        self.sidx_count = self.sidx_count.saturating_add(1);
        self.first_sidx = Some(carried);
        if self.index.sidx.is_none() {
            self.index.sidx = Some(crate::frag_layout::SegmentIndexForm {
                version: index.version,
                flags: index.flags,
                reference_id: TrackId::new(index.reference_id),
                timescale,
                earliest_presentation_time: index.earliest_presentation_time,
                reference_type: index.references.first().map_or(0, |r| r.reference_type),
                sap_type: index.references.first().map_or(0, |r| r.sap_type),
                reserved: index.reserved,
                first_offset: index.first_offset,
                references: index
                    .references
                    .iter()
                    .map(|reference| crate::frag_layout::SegmentIndexReference {
                        reference_type: reference.reference_type,
                        referenced_size: reference.referenced_size,
                        duration: reference.subsegment_duration,
                        starts_with_sap: reference.starts_with_sap,
                        sap_type: reference.sap_type,
                        sap_delta_time: reference.sap_delta_time,
                    })
                    .collect(),
                fragments: index.references.len(),
            });
        }
        let current = SegmentIndex {
            index,
            anchor: end_of(range)?,
        };
        let followed = if let Some(mut request) = self
            .seek
            .filter(|request| matches!(request.phase, SeekPhase::Scanning))
        {
            let reading = (self.config.limits.max_remembered_indexes > 0).then_some(&current);
            if reading.is_some() && current.index.reference_id == request.track.value() {
                let reach = span_end(&current);
                if reach > request.resume {
                    request.resume = reach;
                    request.tail = last_entry(&current);
                }
            }
            let target = self.indexed_target(&request, reading)?;
            if target.is_none() {
                // Another track's index (or none of them reaches the time):
                // keep scanning.
                self.seek = Some(request);
            }
            target.map(|entry| (request, entry))
        } else {
            None
        };
        if self.indexes.len() < self.config.limits.max_remembered_indexes {
            self.indexes.push(current);
        }
        match followed {
            Some((request, entry)) => self.follow(request, entry),
            None => Ok(()),
        }
    }

    fn accept_mfra_trailer(&mut self, bytes: &[u8]) -> Result<()> {
        let Some(request) = self.seek.take() else {
            return Err(Error::InvalidInput("mfra trailer with no seek pending"));
        };
        let Some(total) = self.config.total_len else {
            return self.no_mfra(request);
        };
        let Ok(offset_box) = MovieFragmentRandomAccessOffsetBox::parse(bytes) else {
            return self.no_mfra(request);
        };
        let size = u64::from(offset_box.parent_size);
        if size < MFRO_BOX_LEN || size > total {
            return self.no_mfra(request);
        }
        let range = ByteRange::new(total - size, size);
        self.request(range.offset(), range.len())?;
        self.pending = Some(Pending::Mfra(range));
        self.seek = Some(SeekRequest {
            phase: SeekPhase::Mfra,
            ..request
        });
        Ok(())
    }

    /// Record the trailing `mfra`'s form so a rewrite can regenerate it from
    /// its own positions. A box this crate cannot read states no form, exactly
    /// as it was ignored before.
    fn accept_mfra_form(&mut self, range: ByteRange, bytes: &[u8]) -> Result<()> {
        let mut notes = Vec::new();
        let parsed = {
            let mut sink =
                crate::box_support::Notes::new(bytes, range.offset(), self.tolerated(), &mut notes);
            crate::box_types::parse_box(bytes).and_then(|(header, _)| {
                MovieFragmentRandomAccessBox::parse_body_notes(header.body, Some(&mut sink))
            })
        };
        let Ok(mfra) = parsed else {
            return Ok(());
        };
        self.report_notes(notes);
        let mut tracks = Vec::with_capacity(mfra.tfra.len());
        for tfra in &mfra.tfra {
            tracks.push(crate::frag_layout::MfraTrackForm {
                track_id: tfra.track_id,
                version: tfra.version,
                lengths: crate::frag_layout::TfraLengthSizes {
                    traf: tfra.length_size_of_traf_num,
                    trun: tfra.length_size_of_trun_num,
                    sample: tfra.length_size_of_sample_num,
                },
                entries: self.tfra_entries(tfra),
                traf_number: tfra.entries.first().and_then(|first| {
                    tfra.entries
                        .iter()
                        .all(|entry| entry.traf_number == first.traf_number)
                        .then_some(first.traf_number)
                }),
            });
        }
        self.index.mfra = Some(crate::frag_layout::MfraForm { tracks });
        Ok(())
    }

    /// Which samples a `tfra` lists: one entry per fragment the track
    /// appeared in, at its first sample, is the fragment starts; several
    /// entries for one `moof` are every sync sample; anything else is the
    /// first sync sample of a fragment.
    fn tfra_entries(
        &self,
        tfra: &crate::timing::TrackFragmentRandomAccessBox,
    ) -> crate::frag_layout::TfraEntries {
        use crate::frag_layout::TfraEntries;
        let fragments = self
            .tracks
            .iter()
            .position(|info| info.track_id == tfra.track_id)
            .and_then(|index| self.track_fragments.get(index))
            .copied()
            .unwrap_or(0);
        let at_start = tfra
            .entries
            .iter()
            .all(|entry| entry.trun_number == 1 && entry.sample_number == 1);
        if tfra
            .entries
            .windows(ADJACENT_ENTRIES)
            .any(|pair| pair[0].moof_offset == pair[1].moof_offset)
        {
            TfraEntries::EverySync
        } else if at_start && u64::try_from(tfra.entries.len()).is_ok_and(|n| n == fragments) {
            TfraEntries::FragmentStart
        } else {
            TfraEntries::FirstSync
        }
    }

    fn accept_mfra(&mut self, range: ByteRange, bytes: &[u8]) -> Result<()> {
        let Some(request) = self.seek.take() else {
            return Err(Error::InvalidInput("mfra with no seek pending"));
        };
        let mut notes = Vec::new();
        let parsed = {
            let mut sink =
                crate::box_support::Notes::new(bytes, range.offset(), self.tolerated(), &mut notes);
            crate::box_types::parse_box(bytes).and_then(|(header, _)| {
                MovieFragmentRandomAccessBox::parse_body_notes(header.body, Some(&mut sink))
            })
        };
        let mfra = match parsed {
            Ok(mfra) => mfra,
            Err(err) => {
                // A trailing index serves seeking only: a seek that cannot be
                // answered is `NoIndex`, not a refusal to play.
                self.skip_faulty(*b"mfra", range, err)?;
                return self.no_mfra(request);
            }
        };
        self.report_notes(notes);
        let Some(offset) = mfra
            .tfra
            .iter()
            .find(|tfra| tfra.track_id == request.track)
            .and_then(|tfra| moof_in_tfra(tfra, request.decode_time))
        else {
            return self.no_mfra(request);
        };
        self.reposition(offset)
    }
}

/// Whether a top-level box is carried for a rewrite. A trailing `mfra` is not:
/// its `tfra` entries address the source's fragments, so carrying it into a
/// rewritten file would leave a stale index (the writer does not rebuild one).
/// A `styp`/`emsg` belongs to the fragment run it precedes and is emitted by
/// the caller that writes that run.
fn carried_top_level(fourcc: &[u8; BOX_TYPE_SIZE]) -> bool {
    fourcc != b"mfra" && fourcc != b"styp" && fourcc != b"emsg"
}

/// Whether a top-level box is read for its typed form even when nothing is
/// carried for a rewrite.
fn typed_top_level(fourcc: &[u8; BOX_TYPE_SIZE]) -> bool {
    fourcc == b"etyp"
        || fourcc == b"otyp"
        || *fourcc == crate::atsc_event::EVTI
        || *fourcc == crate::watermark::WMPI
        || *fourcc == crate::adobe::ABST
        || *fourcc == crate::adobe::AFRA
}

/// Whether an opaque `stsd` holds an entry with a body, which means a known
/// four-CC failed to parse. A header-only entry is a caller's raw sample entry
/// and stays legal in both modes.
fn opaque_stsd_has_body(stsd: &[u8]) -> bool {
    let Some(body) = stsd.get(BOX_HEADER_MIN_SIZE..) else {
        return false;
    };
    if body.len() < FULLBOX_EXTRA_SIZE + core::mem::size_of::<u32>() {
        return false;
    }
    let Ok(count) =
        broadcast_core::wire::Reader::at(body, FULLBOX_EXTRA_SIZE).u32("stsd entry count")
    else {
        return false;
    };
    let mut at = FULLBOX_EXTRA_SIZE + core::mem::size_of::<u32>();
    for _ in 0..count {
        let Some(entry) = body.get(at..) else {
            return false;
        };
        let Ok(header) = BoxHeader::parse(entry) else {
            return false;
        };
        let header_size = u64::try_from(header.header_size()).unwrap_or(u64::MAX);
        if header.size == 0 {
            return entry.len() as u64 > header_size;
        }
        if header.size > header_size {
            return true;
        }
        if header.size < header_size {
            return false;
        }
        at = at.saturating_add(header.header_size());
    }
    false
}

/// Whether a fragment parse failure is one the permissive mode tolerates.
///
/// A `LimitExceeded` is never tolerated: the caps bind both modes.
/// The `trun` samples one parsed `moof` holds.
fn decoded_samples(moof: &MovieFragmentBox) -> u64 {
    moof.traf
        .iter()
        .flat_map(|traf| &traf.trun)
        .fold(0u64, |total, run| {
            total.saturating_add(run.samples.len() as u64)
        })
}

fn tolerable_fragment_error(error: &Error) -> bool {
    matches!(
        error,
        Error::BufferTooShort(_)
            | Error::InvalidInput(_)
            | Error::UnsupportedFeature(_)
            | Error::SampleDataBudgetExceeded { .. }
            | Error::ZeroWidthTrunBudgetExceeded { .. }
    )
}

/// Two neighbouring `tfra` entries: the pair that shares a `moof_offset` when
/// the table lists every sync sample of a fragment.
const ADJACENT_ENTRIES: usize = 2;

/// The decode time at which a track's `stts` ends: where a following fragment
/// without `tfdt` continues the timeline (§8.8.12).
fn table_decode_end(stbl: &crate::init_segment::SampleTableBox) -> u64 {
    stbl.children
        .iter()
        .find_map(|child| match child {
            StblChild::Stts(stts) => Some(stts),
            _ => None,
        })
        .map_or(0, |stts| {
            stts.entries.iter().fold(0u64, |end, entry| {
                end.saturating_add(u64::from(entry.sample_count) * u64::from(entry.sample_delta))
            })
        })
}

/// Where `time`, in the index's own timescale, falls among a `sidx`'s
/// references (§8.14.3).
///
/// Reference offsets start at the box's `first_offset` past the byte following
/// the `sidx`, and each later reference follows the previous one's
/// `referenced_size`; each covers `subsegment_duration` from the end of the
/// one before, the first from `earliest_presentation_time`.
fn locate_in_index(index: &SegmentIndex, time: u64) -> Result<Located> {
    let mut start = index.index.earliest_presentation_time;
    let Some(mut offset) = index.anchor.checked_add(index.index.first_offset) else {
        return Ok(Located::Empty);
    };
    let mut last = None;
    for (position, reference) in index.index.references.iter().enumerate() {
        let entry = IndexEntry {
            offset,
            nested: reference.reference_type != 0,
        };
        if position == 0 && time < start {
            return Ok(Located::Before(entry));
        }
        let Some(end) = start.checked_add(u64::from(reference.subsegment_duration)) else {
            return Err(Error::ArithmeticOverflow {
                what: WHAT_INDEX_END_OVERFLOW,
            });
        };
        if time < end {
            return Ok(Located::Covers(entry));
        }
        last = Some(entry);
        start = end;
        let Some(next) = offset.checked_add(u64::from(reference.referenced_size)) else {
            break;
        };
        offset = next;
    }
    Ok(last.map_or(Located::Empty, Located::After))
}

/// The offset one past the last byte a `sidx` references.
fn span_end(index: &SegmentIndex) -> Option<u64> {
    index.index.references.iter().try_fold(
        index.anchor.checked_add(index.index.first_offset)?,
        |at, r| at.checked_add(u64::from(r.referenced_size)),
    )
}

/// The last reference of a `sidx`.
fn last_entry(index: &SegmentIndex) -> Option<IndexEntry> {
    let last = index.index.references.last()?;
    let before: u64 = index
        .index
        .references
        .iter()
        .take(index.index.references.len().saturating_sub(1))
        .map(|reference| u64::from(reference.referenced_size))
        .sum();
    Some(IndexEntry {
        offset: index
            .anchor
            .checked_add(index.index.first_offset)?
            .checked_add(before)?,
        nested: last.reference_type != 0,
    })
}

/// The `moof` a `tfra` names for `decode_time`: the last listed sync sample at
/// or before it, or the first when the time precedes every entry (§8.8.10).
fn moof_in_tfra(
    tfra: &crate::timing::TrackFragmentRandomAccessBox,
    decode_time: u64,
) -> Option<u64> {
    let mut chosen = None;
    for entry in &tfra.entries {
        if entry.time <= decode_time {
            chosen = Some(entry.moof_offset);
        } else {
            break;
        }
    }
    chosen.or_else(|| tfra.entries.first().map(|entry| entry.moof_offset))
}

impl Reader {
    /// The next step.
    ///
    /// Named `step`, not `next`: each step borrows the reader (the
    /// [`Step::Tracks`] arm hands out its own track table), which
    /// [`Iterator::next`]'s signature cannot express.
    pub fn step(&mut self) -> Result<Step<'_>> {
        if let Some(damage) = self.next_damage()? {
            return Ok(Step::Damage(damage));
        }
        if let Some(pending) = self.pending {
            return need_step(pending.range());
        }
        if self.done {
            return Ok(Step::Done);
        }
        if self.seek_phase_scanning() {
            return self.walk_step();
        }
        // A queued fragment whose `mdat` has arrived resolves one at a time,
        // in file order, before the walk reads the next header: a forward-only
        // source has not yet passed a payload it can still address.
        if self.ready.is_none()
            && let Some(fragment) = self.fragments.front_mut()
            && fragment.moof.is_some()
            && (fragment.has_new_mdat() || fragment.try_preceding())
        {
            self.finish_fragment(Unresolved::Keep)?;
        }
        if self.ready.is_some()
            && let Some(step) = self.next_fragment_step()
        {
            return Ok(match step {
                FragmentStep::Fragment(info) => Step::Fragment(info),
                FragmentStep::Sample(sample) => Step::Sample(sample),
            });
        }
        if self.movie.is_some() {
            if !self.emitted_tracks {
                self.emitted_tracks = true;
                return Ok(Step::Tracks(&self.tracks));
            }
            if !self.emitted_metadata {
                self.emitted_metadata = true;
                if self.metadata.is_some() {
                    return self.metadata_step();
                }
            }
            if let Some(sample) = self.next_sample()? {
                return Ok(Step::Sample(sample));
            }
            if !self.fragmented && self.config.source == Source::ForwardOnly {
                // A forward-only caller has already streamed past the sample
                // data, so the boxes after it cannot be re-read; finish here
                // rather than demand a range behind the source's position.
                return self.finish_step();
            }
        }
        self.walk_step()
    }

    fn metadata_step(&self) -> Result<Step<'_>> {
        match self.metadata.as_ref() {
            Some(metadata) => Ok(Step::Metadata(metadata)),
            None => Err(Error::InvalidInput("metadata step without metadata")),
        }
    }

    /// Read the next top-level box header, or finish at the end of the input.
    fn walk_step(&mut self) -> Result<Step<'_>> {
        if let Some(scan) = self.scan {
            let total = self.config.total_len.unwrap_or(u64::MAX);
            if scan.cursor >= scan.limit.min(total) {
                // Nothing ahead can be validated: the rest of the input is
                // unreadable, and the walk says so once.
                self.scan = None;
                self.warn(Warning::Resynchronised {
                    offset: scan.damaged,
                });
                self.done = true;
                return self.finish_step();
            }
            let end = total.min(scan.limit);
            let len = (end - scan.cursor).min(SCAN_WINDOW);
            let range = self.request(scan.cursor, len)?;
            self.pending = Some(Pending::Scan(range));
            return need_step(range);
        }
        match self.next_header_range()? {
            Some(range) => {
                self.pending = Some(Pending::Header(range));
                need_step(range)
            }
            None => {
                if let Some(request) = self
                    .seek
                    .filter(|request| matches!(request.phase, SeekPhase::Scanning))
                {
                    if self.seek_via_mfra(request)? {
                        return self.step();
                    }
                    if let Some(pending) = self.pending {
                        return need_step(pending.range());
                    }
                }
                while !self.fragments.is_empty() {
                    self.finish_fragment(Unresolved::Fail)?;
                    if let Some(step) = self.next_fragment_step() {
                        return Ok(match step {
                            FragmentStep::Fragment(info) => Step::Fragment(info),
                            FragmentStep::Sample(sample) => Step::Sample(sample),
                        });
                    }
                }
                self.finish_step()
            }
        }
    }
}

impl Reader {
    fn next_header_range(&mut self) -> Result<Option<ByteRange>> {
        let len = match self.config.total_len {
            Some(total) if self.pos >= total => return Ok(None),
            Some(total) => (total - self.pos).min(MIN_BOX_HEADER_BYTES),
            None => MIN_BOX_HEADER_BYTES,
        };
        self.request(self.pos, len).map(Some)
    }

    fn request(&mut self, offset: u64, len: u64) -> Result<ByteRange> {
        if self.config.source == Source::ForwardOnly && offset < self.highest_requested {
            return Err(Error::MoovAfterMdatForwardOnly);
        }
        let range = ByteRange::new(offset, len);
        self.highest_requested = self.highest_requested.max(offset);
        Ok(range)
    }

    fn accept_header(&mut self, range: ByteRange, bytes: &[u8]) -> Result<()> {
        let offset = range.offset();
        if bytes.len() < BOX_HEADER_MIN_SIZE {
            // The input ends inside a box header: the bytes cannot describe a
            // box, so the walk stops and reports the tail.
            let end = offset.saturating_add(u64::try_from(bytes.len()).unwrap_or(u64::MAX));
            if self.at_end(end) {
                if !bytes.is_empty() {
                    self.warn(Warning::TrailingBytes {
                        box_type: [0u8; BOX_TYPE_SIZE],
                        offset,
                        carried: u64::try_from(bytes.len()).unwrap_or(u64::MAX),
                    });
                }
                self.done = true;
                return Ok(());
            }
            return Err(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort::new(
                    BOX_HEADER_MIN_SIZE,
                    bytes.len(),
                    "top-level box header",
                ),
            ));
        }
        let raw_size = broadcast_core::wire::Reader::at(bytes, 0).u32("top-level box size")?;
        let uuid = &bytes[4..8] == b"uuid";
        let largesize = raw_size == crate::box_types::SIZE_INDICATES_LARGESIZE;
        let required = MIN_BOX_HEADER_BYTES
            .saturating_add(if largesize {
                crate::box_types::LARGESIZE_SIZE as u64
            } else {
                0
            })
            .saturating_add(if uuid {
                crate::box_types::UUID_TYPE_SIZE as u64
            } else {
                0
            })
            .min(MAX_BOX_HEADER_BYTES);
        let supplied = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        if supplied < required && range.len() < required {
            let len = match self.config.total_len {
                Some(total) => total.saturating_sub(offset).min(required),
                None => required,
            };
            if len > range.len() {
                self.pending = Some(Pending::Header(ByteRange::new(offset, len)));
                return Ok(());
            }
        }
        let header = match BoxHeader::parse(bytes) {
            Ok(header) => header,
            Err(err) => {
                if self.tolerated() {
                    return self.begin_scan(offset);
                }
                return Err(err);
            }
        };
        let mut size = if header.size == 0 {
            let total = self.config.total_len.ok_or(Error::InvalidInput(
                "a size-0 box needs the total input length",
            ))?;
            total.checked_sub(offset).ok_or(Error::InvalidInput(
                "a size-0 box starts past the input end",
            ))?
        } else {
            header.size
        };
        // A size that cannot hold its own header (a `uuid` box needs its
        // extended type too, §4.2) frames nothing.
        if size < header.header_size() as u64 {
            if self.tolerated() {
                return self.begin_scan(offset);
            }
            return Err(Error::BoxSizeUnderflow {
                size,
                header_size: header.header_size(),
            });
        }
        // A size past the end of the address space overruns any known input
        // length, and is handled as the overrun below.
        let mut end = offset
            .checked_add(size)
            .or(self.config.total_len.map(|_| u64::MAX))
            .ok_or(Error::InvalidInput("top-level box end overflow"))?;
        if let Some(total) = self.config.total_len
            && end > total
        {
            // A media box or a structural container that overruns the input is
            // clamped to what the input holds: its bytes are the ones the
            // samples live in or the tables are read from, so they are worth
            // keeping. Any other box is skipped and the walk looks for the
            // next header it can validate.
            let clampable = header.box_type.is(b"mdat")
                || header.box_type.is(b"moof")
                || header.box_type.is(b"moov")
                || header.box_type.is(b"mfra");
            if self.tolerated() && clampable {
                end = total;
                size = end.saturating_sub(offset);
                if header.box_type.is(b"mdat") {
                    if !self.fragments.is_empty() {
                        self.warn_truncated_fragment(offset);
                    } else {
                        self.warn_truncated_mdat(offset);
                    }
                } else if header.box_type.is(b"moof") {
                    self.warn_truncated_fragment(offset);
                    self.done = true;
                } else {
                    self.warn(Warning::ClampedBox {
                        box_type: header.box_type.get(),
                        offset,
                    });
                }
            } else if self.tolerated() {
                return self.begin_scan(offset);
            } else {
                return Err(Error::BufferTooShort(
                    broadcast_core::error::BufferTooShort::new(
                        usize::try_from(size).unwrap_or(usize::MAX),
                        usize::try_from(total.saturating_sub(offset)).unwrap_or(usize::MAX),
                        "top-level box body",
                    ),
                ));
            }
        }
        self.open_box = Some(ByteRange::new(offset, size));
        if header.box_type.is(b"ftyp") {
            if size > self.config.limits.max_moov_bytes {
                return Err(Error::limit_exceeded(
                    "ftyp size",
                    self.config.limits.max_moov_bytes,
                    size,
                ));
            }
            let range = ByteRange::new(offset, size);
            self.request(offset, size)?;
            self.pending = Some(Pending::Ftyp(range));
            self.pos = end;
            return Ok(());
        }
        if header.box_type.is(b"moov") {
            if self.config.source == Source::ForwardOnly && self.saw_mdat {
                return Err(Error::MoovAfterMdatForwardOnly);
            }
            if size > self.config.limits.max_moov_bytes {
                return Err(Error::limit_exceeded(
                    "moov size",
                    self.config.limits.max_moov_bytes,
                    size,
                ));
            }
            let range = ByteRange::new(offset, size);
            self.request(offset, size)?;
            self.pending = Some(Pending::Moov(range));
            self.pos = end;
            return Ok(());
        }
        if header.box_type.is(b"ssix") {
            if size > self.config.limits.max_moov_bytes {
                return Err(Error::limit_exceeded(
                    "subsegment index size",
                    self.config.limits.max_moov_bytes,
                    size,
                ));
            }
            let index = ByteRange::new(offset, size);
            self.request(offset, size)?;
            self.pending = Some(Pending::Subsegment(index));
            self.pos = end;
            return Ok(());
        }
        if header.box_type.is(b"sidx") {
            if size > self.config.limits.max_moov_bytes {
                return Err(Error::limit_exceeded(
                    "index size",
                    self.config.limits.max_moov_bytes,
                    size,
                ));
            }
            let index = ByteRange::new(offset, size);
            self.request(offset, size)?;
            self.pending = Some(Pending::Index(index));
            self.pos = end;
            return Ok(());
        }
        if header.box_type.is(b"moof") {
            if let Some(request) = self
                .seek
                .filter(|request| matches!(request.phase, SeekPhase::Scanning))
            {
                if let Some(resume) = request.resume.filter(|resume| *resume > offset) {
                    self.pos = resume;
                    return Ok(());
                }
                // No `sidx` precedes the fragments: nothing is consumed here,
                // so the walk reads this header again once it has a position.
                self.pos = offset;
                return self.seek_via_mfra(request).map(|_| ());
            }
            // A `moof` ends only a queued fragment whose `mdat` has already
            // arrived; a run of `moof`s ahead of their shared `mdat` (the CMF2
            // shape, one `moof` per track, §8.8.4) stays queued.
            if self
                .fragments
                .front()
                .is_some_and(FragmentState::has_following_mdat)
            {
                self.finish_fragment(Unresolved::Fail)?;
                self.pos = offset;
                return Ok(());
            }
            let limit = self.config.limits.max_fragment_bytes;
            let held: u64 = self.fragments.iter().fold(0u64, |total, fragment| {
                total.saturating_add(fragment.range.len())
            });
            if held.saturating_add(size) > limit {
                return Err(Error::limit_exceeded(
                    "fragment size",
                    limit,
                    held.saturating_add(size),
                ));
            }
            let fragment = ByteRange::new(offset, size);
            self.request(offset, size)?;
            self.pending = Some(Pending::Moof(fragment));
            self.saw_moof = true;
            self.identified_media.clear();
            self.fragment_truncation_reported = false;
            let mdats: Vec<MdatRange> = self
                .last_mdat
                .take()
                .filter(|_| self.config.source == Source::Seekable)
                .into_iter()
                .collect();
            self.pre_moov_between = 0;
            let mdats_preceding = !mdats.is_empty();
            self.fragments.push_back(FragmentState {
                offset,
                range: fragment,
                moof: None,
                preceding: mdats.len(),
                tried_preceding: false,
                tried_mdats: 0,
                mdats,
                before_split: if mdats_preceding {
                    self.between_at_mdat.min(self.between.len())
                } else {
                    self.between.len()
                },
                before: core::mem::take(&mut self.between),
                layout: None,
            });
            self.pos = end;
            return Ok(());
        }
        if header.box_type.is(b"meta") {
            self.saw_file_meta = true;
        }
        if header.box_type.is(b"mfra") && size <= self.config.limits.max_metadata_item_bytes {
            let range = ByteRange::new(offset, size);
            self.request(offset, size)?;
            self.pos = end;
            self.pending = Some(Pending::MfraForm(range));
            return Ok(());
        }
        if header.box_type.is(b"mdat") {
            self.saw_mdat = true;
            let payload = offset.saturating_add(header.header_size() as u64);
            self.between_at_mdat = self.between.len();
            let mut range = MdatRange::new(payload, end).with_box_start(offset);
            if header.size == 0 {
                range = range.with_to_end();
            }
            self.last_mdat = Some(range);
            self.remember_mdat(range);
            self.remember_mdat_span(range, offset, size, header);
            self.note_media_lead(range);
            self.note_leading_mdats();
            self.push_mdat_range(range)?;
        } else if header.box_type.is(&crate::segments::IMDA) {
            self.saw_mdat = true;
            let payload = offset.saturating_add(
                (header.header_size() + crate::segments::IMDA_IDENTIFIER_LEN) as u64,
            );
            self.last_mdat = Some(MdatRange::new(payload, end));
            self.remember_mdat(MdatRange::new(payload, end));
            self.push_mdat_range(MdatRange::new(payload, end))?;
            let head = ByteRange::new(
                offset,
                ((header.header_size() + crate::segments::IMDA_IDENTIFIER_LEN) as u64).min(size),
            );
            self.request(offset, head.len())?;
            self.pos = end;
            self.pending = Some(Pending::Imda {
                head,
                payload_end: end,
            });
            return Ok(());
        } else if self
            .fragments
            .front()
            .is_some_and(FragmentState::has_following_mdat)
            && !header.box_type.is(b"free")
        {
            // A box other than `mdat`/`free` after a fragment's media ends that
            // fragment; nothing is consumed here, so the walk reads this header
            // again as the next step's first box.
            self.finish_fragment(Unresolved::Fail)?;
            self.pos = offset;
            return Ok(());
        }
        self.pos = end;
        if !header.box_type.is(b"mdat")
            && size <= self.config.limits.max_metadata_item_bytes
            && (carried_top_level(&header.box_type.get()) || header.box_type.is(b"styp"))
            && (self.config.limits.max_carried_box_bytes > 0
                || typed_top_level(&header.box_type.get()))
        {
            let range = ByteRange::new(offset, size);
            self.pending = Some(Pending::TopLevel(range));
        }
        Ok(())
    }

    /// Record an `mdat` for a rewrite, bounded by the caller's mdat-range
    /// budget. Beyond it the reader still parses the samples; the writer keeps
    /// only the spans it was given.
    fn remember_mdat_span(
        &mut self,
        payload: MdatRange,
        offset: u64,
        size: u64,
        header: crate::box_types::BoxHeader,
    ) {
        let cap = self.config.limits.max_mdat_ranges_per_fragment;
        if u64::try_from(self.mdats.len()).is_ok_and(|len| len >= u64::from(cap)) {
            if !self.mdat_layout_warned {
                self.mdat_layout_warned = true;
                self.warn(Warning::CarryBudgetExceeded {
                    box_type: *b"mdat",
                    offset,
                    size,
                });
            }
            return;
        }
        self.mdats.push(crate::plan::MdatSpan {
            box_start: offset,
            box_size: size,
            payload_start: payload.start(),
            header: if payload.to_end() {
                crate::plan::MdatHeaderForm::ToEnd
            } else if header.header_size() as u64 > crate::box_types::BOX_HEADER_MIN_SIZE as u64 {
                crate::plan::MdatHeaderForm::Largesize
            } else {
                crate::plan::MdatHeaderForm::Compact
            },
        });
    }

    /// Hand one `mdat`/`imda` payload range to every queued fragment. A
    /// fragment already holding the caller's maximum is ended first with what
    /// it has, so a run of empty `mdat`s cannot grow it without bound.
    /// Note the bytes of an `mdat` that precede the first chunk any track
    /// addresses, once both are known.
    fn note_media_lead(&mut self, range: MdatRange) {
        if let Some(first) = self.first_chunk
            && range.start() <= first
            && first < range.end()
        {
            self.mdat_header = if range.to_end() {
                crate::plan::MdatHeaderForm::ToEnd
            } else if range.start() - range.box_start()
                > crate::box_types::BOX_HEADER_MIN_SIZE as u64
            {
                crate::plan::MdatHeaderForm::Largesize
            } else {
                crate::plan::MdatHeaderForm::Compact
            };
        }
        if self.media_lead.is_some() {
            return;
        }
        let Some(first) = self.first_chunk else {
            return;
        };
        if range.start() < first && first < range.end() {
            self.media_lead = Some(ByteRange::new(range.start(), first - range.start()));
        }
    }

    /// Note the whole `mdat` boxes that sit directly before the `mdat` holding
    /// the first chunk of a movie that is not fragmented: no chunk can address
    /// them, so a rewrite carries them as a source range. Bounded by the
    /// `mdat` ranges the reader keeps (`max_mdat_ranges_per_fragment`).
    fn note_leading_mdats(&mut self) {
        if self.leading_mdats.is_some() {
            return;
        }
        let Some(first) = self.first_chunk else {
            return;
        };
        if self.movie.as_ref().is_none_or(|movie| movie.mvex.is_some()) {
            return;
        }
        let Some(mut at) = self
            .earlier_mdats
            .iter()
            .find(|range| range.start() <= first && first < range.end())
            .map(MdatRange::box_start)
        else {
            return;
        };
        let main = at;
        while let Some(previous) = self.earlier_mdats.iter().find(|range| range.end() == at) {
            at = previous.box_start();
        }
        if at < main {
            self.leading_mdats = Some(ByteRange::new(at, main - at));
        }
    }

    /// Record an `mdat` payload for fragments that address data further back
    /// than the `mdat` just before them, within the caller's
    /// `max_mdat_ranges_per_fragment`; the oldest is forgotten first.
    fn remember_mdat(&mut self, range: MdatRange) {
        let cap =
            usize::try_from(self.config.limits.max_mdat_ranges_per_fragment).unwrap_or(usize::MAX);
        if cap == 0 {
            return;
        }
        while self.earlier_mdats.len() >= cap {
            self.earlier_mdats.pop_front();
        }
        self.earlier_mdats.push_back(range);
    }

    /// The payloads a fragment's runs may address once the `mdat`s recorded
    /// before it are added to those it holds, in file order. `None` when no
    /// recorded payload is new to it.
    fn with_earlier_mdats(&self, state: &FragmentState) -> Option<Vec<MdatRange>> {
        let first = state.mdats.first().map(MdatRange::start);
        let earlier: Vec<MdatRange> = self
            .earlier_mdats
            .iter()
            .copied()
            .filter(|range| {
                range.end() <= state.offset && first.is_none_or(|at| range.start() < at)
            })
            .collect();
        if earlier.is_empty() {
            return None;
        }
        let mut all = earlier;
        all.extend_from_slice(&state.mdats);
        Some(all)
    }

    fn push_mdat_range(&mut self, range: MdatRange) -> Result<()> {
        let cap =
            usize::try_from(self.config.limits.max_mdat_ranges_per_fragment).unwrap_or(usize::MAX);
        while self
            .fragments
            .front()
            .is_some_and(|fragment| fragment.mdats.len() >= cap)
        {
            self.finish_fragment(Unresolved::Fail)?;
        }
        for fragment in &mut self.fragments {
            if fragment.mdats.len() < cap {
                fragment.mdats.push(range);
            }
        }
        Ok(())
    }

    /// Where a top-level box the writer does not model sits, relative to the
    /// boxes the writer emits.
    fn top_level_position(&self) -> BoxPosition {
        if self.saw_mdat {
            BoxPosition::AfterMdat
        } else if self.movie.is_some() {
            BoxPosition::AfterMoov
        } else {
            BoxPosition::AfterFtyp
        }
    }

    /// Keep one top-level box outside `ftyp`/`moov`/`mdat` so a rewrite can
    /// reproduce it in place.
    fn tag_imda(&mut self, head_offset: u64, (identifier, payload_offset): (u32, usize)) {
        let start = head_offset.saturating_add(payload_offset as u64);
        let tag = |range: &mut MdatRange| {
            if range.start() == start {
                *range = range.with_identifier(identifier);
            }
        };
        for fragment in &mut self.fragments {
            fragment.mdats.iter_mut().for_each(tag);
        }
        self.last_mdat.iter_mut().for_each(tag);
        self.earlier_mdats.iter_mut().for_each(tag);
    }

    fn accept_imda(
        &mut self,
        head_offset: u64,
        payload_end: u64,
        (identifier, payload_offset): (u32, usize),
    ) {
        if self.saw_moof {
            return;
        }
        let start = head_offset.saturating_add(payload_offset as u64);
        self.identified_media.push(IdentifiedMediaData {
            identifier,
            payload: ByteRange::new(start, payload_end.saturating_sub(start)),
        });
    }

    /// Start looking forward for the next top-level box header, bounded by the
    /// caller's scan limit.
    fn begin_scan(&mut self, damaged: u64) -> Result<()> {
        let total = self.config.total_len.unwrap_or(u64::MAX);
        let limit = damaged
            .saturating_add(self.config.limits.max_resync_scan_bytes)
            .min(total);
        self.scan = Some(Scan {
            damaged,
            cursor: damaged.saturating_add(MIN_BOX_HEADER_BYTES),
            limit,
        });
        self.pos = damaged;
        Ok(())
    }

    /// Look for the next top-level box header in one scan window.
    ///
    /// A candidate is a header whose four-CC is one the walk understands and
    /// whose declared size is consistent with the input, so a run of random
    /// bytes cannot be mistaken for one.
    fn accept_scan(&mut self, range: ByteRange, bytes: &[u8]) -> Result<()> {
        let Some(scan) = self.scan else {
            return Err(Error::InvalidInput("scan window with no scan"));
        };
        let total = self.config.total_len.unwrap_or(u64::MAX);
        for (position, window) in bytes.windows(BOX_HEADER_MIN_SIZE).enumerate() {
            if window.len() < BOX_HEADER_MIN_SIZE {
                break;
            }
            let candidate = u64::try_from(position).unwrap_or(u64::MAX) + range.offset();
            let fourcc: [u8; BOX_TYPE_SIZE] = window[BOX_TYPE_OFFSET..BOX_HEADER_MIN_SIZE]
                .try_into()
                .unwrap_or([0u8; BOX_TYPE_SIZE]);
            if !resync_type(&fourcc) {
                continue;
            }
            let Ok(raw) = broadcast_core::wire::Reader::at(window, 0).u32("candidate box size")
            else {
                continue;
            };
            let size = match raw {
                0 => total.saturating_sub(candidate),
                1 => {
                    let large = bytes.get(
                        position + BOX_HEADER_MIN_SIZE
                            ..position + BOX_HEADER_MIN_SIZE + LARGESIZE_WIDTH,
                    );
                    match large.and_then(|bytes| bytes.try_into().ok()) {
                        Some(bytes) => u64::from_be_bytes(bytes),
                        None => continue,
                    }
                }
                size => u64::from(size),
            };
            if size < MIN_BOX_HEADER_BYTES {
                continue;
            }
            if total != u64::MAX && candidate.saturating_add(size) > total {
                continue;
            }
            self.warn(Warning::Resynchronised {
                offset: scan.damaged,
            });
            self.scan = None;
            self.pos = candidate;
            return Ok(());
        }
        let next =
            end_of(range)?.saturating_sub(u64::try_from(BOX_HEADER_MIN_SIZE - 1).unwrap_or(0));
        self.scan = Some(Scan {
            cursor: next.max(range.offset().saturating_add(1)),
            ..scan
        });
        Ok(())
    }

    fn accept_top_level(&mut self, range: ByteRange, bytes: &[u8]) -> Result<()> {
        let (item, _) = parse_box(bytes)?;
        // The file-type declarations only describe the file; one that cannot
        // be parsed is still carried below.
        match &item.four_cc() {
            b"etyp" => match crate::segments::ExtendedTypeBox::parse(bytes) {
                Ok(typed) => self.extended_type = Some(typed),
                Err(err) => self.skip_faulty(*b"etyp", range, err)?,
            },
            b"otyp" => match crate::segments::OriginalFileTypeBox::parse(bytes) {
                Ok(typed) => self.original_type = Some(typed),
                Err(err) => self.skip_faulty(*b"otyp", range, err)?,
            },
            &crate::adobe::ABST => match crate::adobe::BootstrapInfoBox::parse(bytes) {
                Ok(typed) => self.bootstrap_info = Some(typed),
                Err(err) => self.skip_faulty(crate::adobe::ABST, range, err)?,
            },
            &crate::adobe::AFRA => match crate::adobe::FragmentRandomAccessBox::parse(bytes) {
                Ok(typed) => self.fragment_random_access = Some(typed),
                Err(err) => self.skip_faulty(crate::adobe::AFRA, range, err)?,
            },
            &crate::atsc_event::EVTI => {
                match crate::atsc_event::EventInformationBox::parse(bytes) {
                    Ok(typed) => self.push_prelude(FragmentPrelude::EventInformation(typed), range),
                    Err(err) => self.skip_faulty(crate::atsc_event::EVTI, range, err)?,
                }
            }
            &crate::watermark::WMPI => match crate::watermark::WMPaceInfoBox::parse(bytes) {
                Ok(typed) => self.push_prelude(FragmentPrelude::WatermarkPaceInfo(typed), range),
                Err(err) => self.skip_faulty(crate::watermark::WMPI, range, err)?,
            },
            _ => {}
        }
        let budget = self.config.limits.max_carried_box_bytes;
        if budget == 0 {
            return Ok(());
        }
        let size = bytes.len() as u64;
        if self.carried_bytes.saturating_add(size) > budget {
            if !self.tolerated() {
                return Err(Error::limit_exceeded(
                    "carried top-level bytes",
                    budget,
                    self.carried_bytes.saturating_add(size),
                ));
            }
            self.warn(Warning::CarryBudgetExceeded {
                box_type: item.four_cc(),
                offset: range.offset(),
                size,
            });
            return Ok(());
        }
        self.carried_bytes = self.carried_bytes.saturating_add(size);
        let carried = OpaqueBox {
            box_type: item.four_cc(),
            data: item.payload().to_vec(),
            to_end: item.to_end(),
            largesize: item.has_largesize(),
        };
        if !self.saw_moof && carried.box_type == *b"styp" {
            self.index.index_prefix.push(carried);
            return Ok(());
        }
        if !self.saw_moof && carried.box_type == *b"prft" && !self.index.index_prefix.is_empty() {
            self.index.index_suffix.push(carried);
            return Ok(());
        }
        if self.saw_mdat {
            if self.movie.is_none() {
                self.pre_moov_between = self.pre_moov_between.saturating_add(1);
            }
            self.between.push(carried);
        } else {
            let position = self.top_level_position();
            self.top_level.push(TopLevelBox {
                position,
                data: carried,
            });
        }
        Ok(())
    }

    fn accept_ftyp(&mut self, range: ByteRange, bytes: &[u8]) -> Result<()> {
        match FileTypeBox::parse_box(bytes) {
            Ok(brand) => self.brand = Some(brand),
            Err(err) => {
                self.skip_faulty(*b"ftyp", range, err)?;
            }
        }
        Ok(())
    }

    fn accept_moof(&mut self, bytes: &[u8]) -> Result<()> {
        let tolerate = self.tolerated();
        let mut notes = Vec::new();
        let offset = match self.fragments.back() {
            Some(fragment) => fragment.range.offset(),
            None => {
                return Err(Error::InvalidInput(
                    "moof supplied with no fragment pending",
                ));
            }
        };
        let samples_limit = self.config.limits.max_fragment_samples;
        let held = self
            .fragments
            .iter()
            .filter_map(|fragment| fragment.moof.as_ref())
            .fold(0u64, |total, moof| {
                total.saturating_add(decoded_samples(moof))
            });
        let mut budget = crate::movie_fragment::SampleBudget {
            zero_width: self.config.limits.max_zero_width_trun_samples,
            zero_width_limit: self.config.limits.max_zero_width_trun_samples,
            fragment: Some(crate::movie_fragment::FragmentSamples {
                remaining: usize::try_from(samples_limit.saturating_sub(held))
                    .unwrap_or(usize::MAX),
                limit: samples_limit,
            }),
        };
        let parsed = {
            let mut sink = crate::box_support::Notes::new(bytes, offset, tolerate, &mut notes);
            parse_box(bytes).and_then(|(header, _)| {
                MovieFragmentBox::parse_body_within_notes(header.body, &mut budget, Some(&mut sink))
            })
        };
        self.report_notes(core::mem::take(&mut notes));
        match parsed {
            Ok(mut moof) => {
                let Some(fragment) = self.fragments.back_mut() else {
                    return Err(Error::InvalidInput(
                        "moof supplied with no fragment pending",
                    ));
                };
                // The layout is the moof's *wire* state: the `trex` defaults
                // below are filled into the `tfhd` so the samples resolve, and
                // are not fields the source wrote.
                let layout = match crate::frag_layout::FragmentLayout::from_moof(&moof, offset) {
                    Ok(layout) => layout,
                    // A fragment whose own fields cannot be recorded is
                    // dropped whole and reported; the walk carries on with the
                    // next box.
                    Err(_) if tolerate => {
                        self.fragments.pop_back();
                        self.warn(Warning::MalformedFragment { offset });
                        return Ok(());
                    }
                    Err(err) => return Err(err),
                };
                let mut layout = layout;
                layout.before = core::mem::take(&mut fragment.before);
                fragment.layout = Some(layout);
                apply_trex_defaults(&mut moof, &self.trex);
                fragment.moof = Some(moof);
                Ok(())
            }
            Err(err) if tolerate && tolerable_fragment_error(&err) => {
                self.fragments.pop_back();
                let truncated = self.config.total_len.is_some_and(|total| self.pos >= total);
                if !self.done {
                    if truncated {
                        self.warn_truncated_fragment(offset);
                    } else {
                        self.warn(Warning::MalformedFragment { offset });
                    }
                }
                if truncated {
                    self.done = true;
                }
                Ok(())
            }
            Err(err) => Err(err),
        }
    }

    fn accept_moov(&mut self, range: ByteRange, bytes: &[u8]) -> Result<()> {
        if self.movie.is_some() {
            // A second track table is a new presentation: the samples already
            // handed out cannot be combined with it, so the caller must start
            // a new stage (this predates the damage lane and is a contract,
            // not a fault).
            return Err(Error::InvalidInput(
                "a second moov box starts a new presentation; start a new stage",
            ));
        }
        // The source's own bytes first: a `moov` that parses as it stands is
        // read from them unchanged, so a clean file re-emits byte for byte.
        let mut repaired = Vec::new();
        let mut notes = Vec::new();
        let mut movie = match self.parse_moov(bytes, range.offset(), &mut notes) {
            Ok(movie) => movie,
            Err(err) if self.tolerated() => {
                // A structural fault the raw bytes state: clamp the overruns
                // and patch a zero movie timescale in one copy, then read
                // that. The reports say which boxes were repaired.
                repaired.extend_from_slice(bytes);
                let before_repair = self.warnings.len();
                sanitize_moov(&mut repaired, range.offset(), &mut self.warnings);
                let declared_past_input =
                    BoxHeader::parse(bytes).is_ok_and(|header| header.size > range.len());
                let clamped = declared_past_input
                    || self.warnings[before_repair..].iter().any(|warning| {
                        matches!(
                            warning,
                            Warning::ClampedBox { box_type, offset }
                                if *box_type == *b"moov" && *offset == range.offset()
                        )
                    });
                let mut retry = Vec::new();
                match self.parse_moov(&repaired, range.offset(), &mut retry) {
                    Ok(movie) => {
                        notes = retry;
                        movie
                    }
                    Err(_) if clamped => {
                        // The box was already reported as clamped to what the
                        // input holds; the bytes left cannot describe a movie,
                        // so it is skipped like any other unreadable box.
                        return Ok(());
                    }
                    Err(_) => return Err(err),
                }
            }
            Err(err) => return Err(err),
        };
        let source: &[u8] = if repaired.is_empty() {
            bytes
        } else {
            &repaired
        };
        self.report_notes(core::mem::take(&mut notes));
        if movie.mvhd.timescale.is_none() {
            if !self.tolerated() {
                return Err(zero_timescale());
            }
            // The movie timescale only scales `mvhd`/`elst` durations; a zero
            // one is read as 1 where the reader computes with it and reported,
            // as no duration in it can mean anything. The stored `mvhd` keeps
            // the zero, so a rewrite from the plan writes it back.
            let offset = parse_box(source)
                .ok()
                .and_then(|(movie_box, _)| {
                    child(movie_box.body, b"mvhd", TRAK_DEPTH, &self.config.limits)
                        .ok()
                        .flatten()
                })
                .and_then(|mvhd| range_in(source, mvhd, range.offset()))
                .map_or(range.offset(), |located| located.offset());
            self.warn(Warning::ZeroMovieTimescale { offset });
        }
        let unreadable_tracks = movie.opaque.iter().any(|child| child.box_type == TRAK);
        if movie.tracks.is_empty()
            && movie.mvex.is_none()
            && !(unreadable_tracks && self.tolerated())
        {
            // Nothing to play: the input states no track at all.
            return Err(Error::InvalidInput(
                "the movie states no track, so no sample can be played",
            ));
        }
        let mut tracks = Vec::with_capacity(movie.tracks.len());
        let mut cursors = Vec::new();
        let mut crypto = Vec::with_capacity(movie.tracks.len());
        let mut progressive_iv_sizes = Vec::with_capacity(movie.tracks.len());
        let mut decode_times = Vec::with_capacity(movie.tracks.len());
        let mut sample_counts = Vec::with_capacity(movie.tracks.len());
        let mut sample_references = Vec::with_capacity(movie.tracks.len());
        let mut dropped_tracks: Vec<usize> = Vec::new();
        for (index, trak) in movie.tracks.iter().enumerate() {
            // A track whose own description, sample entries or sample table
            // cannot be read costs that track: it is reported and the others
            // still play.
            let built = raw_stsd_entries(source, index, &self.config.limits, range.offset())
                .and_then(|raw| {
                    if tracks
                        .iter()
                        .any(|seen: &TrackInfo| seen.track_id == trak.tkhd.track_id)
                    {
                        return Err(Error::InvalidInput(
                            "two tracks state the same track_ID (ISO/IEC 14496-12:2026 §8.3.2)",
                        ));
                    }
                    self.check_opaque_stsd(trak, &raw)?;
                    self.check_wave_esds(trak, &raw)?;
                    self.check_uncompressed_ycbcr(trak, &raw);
                    self.check_channel_layout(trak, &raw);
                    let crypto = track_crypto(trak, &raw)?;
                    let info = build_track_info(
                        trak,
                        raw,
                        self.config.registry.as_ref(),
                        &self.config.limits,
                    )?;
                    Ok((info, crypto))
                });
            let (mut info, track_crypto) = match built {
                Ok(built) => built,
                // A caller's cap binds in every mode.
                Err(err) if self.tolerated() && !matches!(err, Error::LimitExceeded(_)) => {
                    let located = stbl_range(source, index, &self.config.limits, range.offset())
                        .or_else(|| trak_range(source, index, &self.config.limits, range.offset()));
                    let mut report = track_dropped(located.map_or(0, |range| range.offset()));
                    if let (Some(range), Some(tkhd)) = (located, Some(&trak.tkhd)) {
                        report = report
                            .with_byte_range(broadcast_core::range::ByteRange::new(
                                range.offset(),
                                range.len(),
                            ))
                            .with_track(tkhd.track_id);
                    }
                    self.reports.push_back(report);
                    dropped_tracks.push(index);
                    continue;
                }
                Err(err) => return Err(err),
            };
            if let Some(groups) = track_crypto
                .as_ref()
                .and_then(|crypto| crypto.groups.as_ref())
            {
                info.encryption_groups = groups
                    .entries()
                    .iter()
                    .map(|entry| SampleEncryptionGroupEntry::clone(entry))
                    .collect();
            }
            let kept_index = tracks.len();
            let mut declared_samples = 0u32;
            let bases = track_data_references(trak, &info.entries);
            let external = bases.contains(&DataReferenceBase::External);
            if uses_unknown_data_entry(trak, &info.entries) {
                let mut report = unknown_data_entry(info.track_id);
                if let Some(located) =
                    dref_range(source, index, &self.config.limits, range.offset())
                {
                    report = report.with_byte_range(broadcast_core::range::ByteRange::new(
                        located.offset(),
                        located.len(),
                    ));
                }
                self.reports.push_back(report);
            }
            if external {
                let mut report = external_data(info.track_id);
                if let Some(located) =
                    dref_range(source, index, &self.config.limits, range.offset())
                {
                    report = report.with_byte_range(broadcast_core::range::ByteRange::new(
                        located.offset(),
                        located.len(),
                    ));
                }
                self.reports.push_back(report);
            }
            // Offsets of another file say nothing about this one's length.
            let file_len = if external {
                None
            } else {
                self.config.total_len
            };
            sample_references.push(bases);
            if let Some(stbl) = sample_table(trak) {
                let iv_size = track_crypto.as_ref().map(|crypto| {
                    crate::sample_table::AuxInput::new(crypto.default_iv_size())
                        .with_track_senc(crate::sample_table::track_senc(trak))
                });
                let table_range = stbl_range(source, index, &self.config.limits, range.offset());
                let (state, defects) = if self.tolerated() {
                    CursorState::tolerant(
                        stbl,
                        info.track_id,
                        &self.config.limits,
                        file_len,
                        iv_size,
                        Some(info.entries.len()),
                    )?
                } else {
                    (
                        Some(CursorState::new_counted(
                            stbl,
                            info.track_id,
                            &self.config.limits,
                            file_len,
                            iv_size,
                            Some(info.entries.len()),
                        )?),
                        Vec::new(),
                    )
                };
                self.report_table_defects(&info, table_range, &defects);
                if let Some(state) = state {
                    declared_samples = state.remaining();
                    cursors.push(CursorSlot {
                        track_index: kept_index,
                        state,
                    });
                }
            }
            let table_range = if sample_table(trak).is_some() {
                stbl_range(source, index, &self.config.limits, range.offset())
            } else {
                None
            };
            inherit_duration(
                &mut info,
                trak,
                table_range,
                self.tolerated(),
                movie.mvex.is_some(),
                &mut self.reports,
            );
            progressive_iv_sizes.push(track_crypto.as_ref().map(TrackCrypto::default_iv_size));
            crypto.push(track_crypto);
            decode_times.push(sample_table(trak).map_or(0, table_decode_end));
            sample_counts.push(declared_samples);
            tracks.push(info);
        }
        for index in dropped_tracks.into_iter().rev() {
            movie.tracks.remove(index);
        }
        inherit_movie_duration(&mut movie, &mut self.reports);
        self.fragmented = movie.mvex.is_some();
        self.trex = movie
            .mvex
            .as_ref()
            .map(|mvex| mvex.trex.clone())
            .unwrap_or_default();
        self.level_assignment = movie.mvex.as_ref().and_then(|mvex| mvex.leva.clone());
        let mut movie_metadata = match self.movie_metadata(&movie) {
            Ok(metadata) => metadata,
            // The parse-time notes already named the atom that would not
            // parse; losing the metadata view is all that costs.
            Err(_) if self.tolerated() => None,
            Err(err) => return Err(err),
        };
        if let Some(metadata) = movie_metadata.take() {
            self.metadata = Some(MovieMetadata {
                movie: metadata,
                tracks: Vec::new(),
            });
        }
        for trak in &movie.tracks {
            let metadata = match trak.metadata(&self.config.limits) {
                Ok(metadata) => metadata,
                Err(_) if self.tolerated() => None,
                Err(err) => return Err(err),
            };
            if let Some(metadata) = metadata {
                self.metadata
                    .get_or_insert_with(MovieMetadata::default)
                    .tracks
                    .push((trak.tkhd.track_id, metadata));
            }
        }
        if let Some(metadata) = self.metadata.as_ref() {
            apply_itunsmpb(&mut tracks, metadata);
        }
        self.emitted_metadata = false;
        self.sample_references = sample_references;
        self.first_chunk = match crate::plan::first_chunk_offset(&movie) {
            Ok(first) => first,
            Err(_) if self.tolerated() => None,
            Err(err) => return Err(err),
        };
        let fragmented = movie.mvex.is_some();
        self.movie = Some(movie);
        let seen: Vec<MdatRange> = self
            .last_mdat
            .iter()
            .chain(self.earlier_mdats.iter())
            .copied()
            .collect();
        for range in seen {
            self.note_media_lead(range);
        }
        self.note_leading_mdats();
        let leading = core::mem::take(&mut self.pre_moov_between).min(self.between.len());
        if fragmented {
            for carried in self.between.drain(..leading) {
                self.top_level.push(TopLevelBox {
                    position: BoxPosition::BeforeMoov,
                    data: carried,
                });
            }
        }
        self.tracks = tracks;
        self.cursors = cursors;
        self.crypto = crypto;
        self.progressive_iv_sizes = progressive_iv_sizes;
        self.played = alloc::vec![false; decode_times.len()];
        self.track_fragments = alloc::vec![0; decode_times.len()];
        self.decode_times = decode_times;
        self.sample_counts = sample_counts;
        self.emitted_tracks = false;
        Ok(())
    }

    /// Parse one `moov` from exactly these bytes, collecting the walk's notes.
    fn parse_moov(
        &self,
        source: &[u8],
        offset: u64,
        notes: &mut Vec<crate::box_support::Note>,
    ) -> Result<MovieBox> {
        let mut sink = crate::box_support::Notes::new(source, offset, self.tolerated(), notes);
        MovieBox::parse_notes(source, Some(&mut sink), &self.config.limits)
    }

    fn movie_metadata(&self, movie: &MovieBox) -> Result<Option<crate::metadata::Metadata>> {
        movie.metadata(&self.config.limits)
    }

    /// Resolve the pending fragment's samples into [`Reader::ready`].
    ///
    /// A fragment with no `moof` yet (its body was never supplied because the
    /// input ended inside it) leaves [`Reader::ready`] empty. When a run does
    /// not resolve inside the `mdat` payloads located so far, `unresolved`
    /// decides whether that is the end of the fragment ([`Unresolved::Fail`])
    /// or a fragment still waiting for a later `mdat` ([`Unresolved::Keep`]).
    fn finish_fragment(&mut self, unresolved: Unresolved) -> Result<()> {
        let Some(state) = self.fragments.pop_front() else {
            return Ok(());
        };
        let Some(moof) = state.moof.as_ref() else {
            return Ok(());
        };
        let at_end = self.config.total_len.is_some_and(|total| self.pos >= total);
        let partial = unresolved == Unresolved::Fail && at_end && self.tolerated();
        #[cfg(feature = "scan-counters")]
        {
            self.fragment_resolutions += 1;
        }
        let first = self.resolve_fragment(&state, &state.mdats, moof, partial);
        if let Err(Error::ArithmeticOverflow { what }) = &first {
            if !self.tolerated() {
                return first.map(|_| ());
            }
            self.reports.push_back(overflow_damage(what, *b"trun"));
            self.clear_pending_fragment_meta();
            return Ok(());
        }
        let incomplete = match &first {
            Ok(resolved) => resolved.truncated,
            Err(_) => true,
        };
        if incomplete
            && unresolved == Unresolved::Fail
            && let Some(all) = self.with_earlier_mdats(&state)
            && let Ok(resolved) = self.resolve_fragment(&state, &all, moof, false)
        {
            if self.config.source == Source::ForwardOnly {
                self.warn(Warning::FragmentDataBehindPosition {
                    offset: state.offset,
                });
                self.clear_pending_fragment_meta();
                return Ok(());
            }
            let claimed: u64 = resolved
                .samples
                .iter()
                .map(|sample| u64::from(sample.size))
                .sum();
            let allowance = self.earlier_mdats.iter().fold(0u64, |total, range| {
                total.saturating_add(range.end().saturating_sub(range.start()))
            });
            let total = self.behind_claimed.saturating_add(claimed);
            if total <= allowance {
                self.behind_claimed = total;
                return self.accept_resolved(&state, moof, resolved);
            }
        }
        let resolved = match first {
            Ok(resolved) => resolved,
            Err(err) => {
                if let Error::ArithmeticOverflow { what } = &err {
                    if !self.tolerated() {
                        return Err(err);
                    }
                    self.reports.push_back(overflow_damage(what, *b"trun"));
                    self.clear_pending_fragment_meta();
                    return Ok(());
                }
                if unresolved == Unresolved::Keep {
                    let mut state = state;
                    state.tried_mdats = state.mdats.len();
                    self.fragments.push_front(state);
                    return Ok(());
                }
                if self.tolerated() && tolerable_fragment_error(&err) {
                    let truncated = self.config.total_len.is_some_and(|total| self.pos >= total);
                    if truncated {
                        self.warn_truncated_fragment(state.offset);
                        self.done = true;
                    } else {
                        self.warn(Warning::MalformedFragment {
                            offset: state.offset,
                        });
                    }
                    self.clear_pending_fragment_meta();
                    return Ok(());
                }
                return Err(err);
            }
        };
        self.accept_resolved(&state, moof, resolved)
    }

    fn clear_pending_fragment_meta(&mut self) {
        self.pending_prelude.clear();
    }

    /// Hold a fragment prelude box for the next fragment, within the caller's
    /// top-level box budget.
    fn push_prelude(&mut self, entry: FragmentPrelude, range: ByteRange) {
        let within = u64::try_from(self.pending_prelude.len())
            .is_ok_and(|held| held < self.config.limits.max_top_level_boxes);
        if within {
            self.pending_prelude.push(entry);
        } else {
            self.warn(Warning::CarryBudgetExceeded {
                box_type: match entry {
                    FragmentPrelude::EventInformation(_) => crate::atsc_event::EVTI,
                    FragmentPrelude::WatermarkPaceInfo(_) => crate::watermark::WMPI,
                },
                offset: range.offset(),
                size: range.len(),
            });
        }
    }

    /// Queue a fragment whose runs resolved.
    fn accept_resolved(
        &mut self,
        state: &FragmentState,
        moof: &MovieFragmentBox,
        mut resolved: ResolvedFragment,
    ) -> Result<()> {
        if !resolved.samples.is_empty()
            && resolved
                .samples
                .iter()
                .all(|sample| sample.offset < state.offset)
        {
            let layout = &mut resolved.info.layout;
            layout.media = crate::frag_layout::MediaPlacement::BeforeMoof;
            let split = state.before_split.min(layout.before.len());
            layout.between = layout.before.split_off(split);
        }
        if resolved.truncated {
            let mut delivered: Vec<(TrackId, usize)> = Vec::new();
            for sample in &resolved.samples {
                match delivered.iter_mut().find(|(id, _)| *id == sample.track) {
                    Some((_, count)) => *count += 1,
                    None => delivered.push((sample.track, 1)),
                }
            }
            resolved.info.layout = resolved.info.layout.clone().truncated_to(&delivered);
        }
        for traf in &moof.traf {
            let track_id = traf.tfhd.track_id;
            if !self.tracks.iter().any(|info| info.track_id == track_id) {
                self.warn(Warning::UndeclaredTrack {
                    track_id,
                    offset: state.offset,
                });
            }
        }
        if resolved.key_index_width_unsettled {
            self.warn(Warning::KeyIndexWidthUnsettled {
                offset: state.offset,
            });
        }
        if resolved.truncated && !self.fragment_truncation_reported {
            self.fragment_truncation_reported = true;
            self.deferred_warning = Some(Warning::TruncatedFragment {
                offset: state.offset,
            });
        }
        for track_id in resolved.repeated {
            self.warn(Warning::RepeatedTrackFragment {
                track_id,
                offset: state.offset,
            });
        }
        for (track_id, stated, expected) in resolved.regressions {
            self.warn(Warning::DecodeTimeRegressed {
                track_id,
                stated,
                expected,
                offset: state.offset,
            });
        }
        for (index, decode_time, count) in resolved.cursors {
            self.decode_times[index] = decode_time;
            self.sample_counts[index] = count;
            if let Some(fragments) = self.track_fragments.get_mut(index) {
                *fragments = fragments.saturating_add(1);
            }
            if let Some(played) = self.played.get_mut(index) {
                *played = true;
            }
        }
        self.last_fragment = None;
        let fragment = ReadyFragment {
            info: resolved.info,
            prelude: core::mem::take(&mut self.pending_prelude),
            samples: resolved.samples,
            next: 0,
            emitted: false,
        };
        if self.ready.is_none() {
            self.ready = Some(fragment);
        } else {
            self.ready_queue.push_back(fragment);
        }
        self.clear_pending_fragment_meta();
        Ok(())
    }

    /// Where one track fragment's data is addressed from: its sample entry's
    /// data reference (§8.7.2), with an `imda` found among the fragment's
    /// payloads by identifier (`imdt`) or by the fragment's sequence number
    /// (`snim`).
    fn fragment_data_origin(
        &self,
        moof: &MovieFragmentBox,
        traf: &crate::movie_fragment::TrackFragmentBox,
        mdats: &[MdatRange],
    ) -> DataOrigin {
        let track_id = traf.tfhd.track_id;
        let Some(index) = self
            .tracks
            .iter()
            .position(|info| info.track_id == track_id)
        else {
            return DataOrigin::ThisFile;
        };
        let description_index = traf
            .tfhd
            .sample_description_index
            .or_else(|| {
                self.trex
                    .iter()
                    .find(|trex| trex.track_id == track_id)
                    .map(|trex| trex.default_sample_description_index)
            })
            .unwrap_or(DEFAULT_DESCRIPTION_INDEX);
        let bases = self
            .sample_references
            .get(index)
            .map_or(&[][..], alloc::vec::Vec::as_slice);
        let identifier = match description_index
            .checked_sub(1)
            .and_then(|entry| usize::try_from(entry).ok())
            .and_then(|entry| bases.get(entry))
        {
            Some(DataReferenceBase::External) => return DataOrigin::External,
            Some(DataReferenceBase::Identified(identifier)) => *identifier,
            Some(DataReferenceBase::SequenceNumber) => moof.mfhd.sequence_number,
            Some(DataReferenceBase::SameFile) | None => return DataOrigin::ThisFile,
        };
        DataOrigin::Identified(
            mdats
                .iter()
                .find(|range| range.identifier() == Some(identifier))
                .map(MdatRange::start),
        )
    }

    /// One fragment's samples, addressed through [`sample_ranges_in_run_located`]
    /// against the `mdat` payloads located so far, in the configured order.
    ///
    /// A run whose data a later `mdat` may hold is the resolver's own
    /// `InvalidInput`, which [`Reader::finish_fragment`] decides whether to
    /// treat as "not yet".
    fn resolve_fragment(
        &self,
        state: &FragmentState,
        mdats: &[MdatRange],
        moof: &MovieFragmentBox,
        partial: bool,
    ) -> Result<ResolvedFragment> {
        // The fragment's own media: a sample must live inside one of these
        // payloads, so non-overlapping samples cannot total more than they do.
        let budget = mdats.iter().fold(0u64, |total, range| {
            total.saturating_add(range.end().saturating_sub(range.start()))
        });
        let mut copied_bytes = 0u64;
        let mut rows: Vec<(usize, SampleRef)> = Vec::new();
        let mut truncated = false;
        let mut key_index_width_unsettled = false;
        let mut present: Vec<TrackId> = Vec::new();
        let mut cursors: Vec<(usize, u64, u32)> = Vec::new();
        let mut regressions: Vec<(TrackId, u64, u64)> = Vec::new();
        let mut repeated: Vec<TrackId> = Vec::new();
        for traf in &moof.traf {
            let track_id = traf.tfhd.track_id;
            let Some(index) = self
                .tracks
                .iter()
                .position(|info| info.track_id == track_id)
            else {
                continue;
            };
            if present.contains(&track_id) {
                if !repeated.contains(&track_id) {
                    repeated.push(track_id);
                }
                continue;
            }
            present.push(track_id);
            let running = cursors
                .iter()
                .find(|slot| slot.0 == index)
                .map_or(self.decode_times[index], |slot| slot.1);
            let stated = match &traf.tfdt {
                Some(tfdt) => tfdt.base_media_decode_time(),
                None => running,
            };
            // A `tfdt` that starts before what the track already played is
            // kept as stated (a period restart, a splice and a seek all do
            // it, and the file's time is the file's); the reader says so, so a
            // consumer that needs a monotone timeline knows where it breaks.
            let base = stated;
            if self.played.get(index).copied().unwrap_or(false) && stated < running {
                regressions.push((track_id, stated, running));
            }
            let default_description = self
                .trex
                .iter()
                .find(|trex| trex.track_id == track_id)
                .map_or(DEFAULT_DESCRIPTION_INDEX, |trex| {
                    trex.default_sample_description_index
                });
            let description_index = traf
                .tfhd
                .sample_description_index
                .unwrap_or(default_description);
            let bases = self
                .sample_references
                .get(index)
                .map_or(&[][..], alloc::vec::Vec::as_slice);
            let external =
                data_reference_location(bases, description_index) == SampleLocation::External;
            let (mut ranges, mut cut) = sample_ranges_in_run_located(
                state.offset,
                moof,
                track_id,
                mdats,
                budget,
                &mut copied_bytes,
                &|other| self.fragment_data_origin(moof, other, mdats),
            )?;
            if !external
                && let Some(total) = self.config.total_len
                && let Some(first) = ranges.iter().position(|range| range.end > total)
            {
                ranges.truncate(first);
                cut = true;
            }
            if cut && !partial {
                return Err(Error::InvalidInput(
                    "fragment sample range is outside every mdat payload",
                ));
            }
            if cut {
                truncated = true;
            }
            let (auxes, width_settled) =
                fragment_aux(traf, self.crypto[index].as_ref(), ranges.len())?;
            key_index_width_unsettled |= !width_settled;
            let mut decode_time = base;
            let mut count = cursors
                .iter()
                .find(|slot| slot.0 == index)
                .map_or(self.sample_counts[index], |slot| slot.2);
            for (range, (aux, encryption_group)) in ranges.into_iter().zip(auxes) {
                let composition_offset = i32::try_from(range.composition_offset).map_err(|_| {
                    Error::InvalidInput("sample composition offset leaves the signed 32-bit range")
                })?;
                let sample = SampleRef {
                    track: track_id,
                    index: count,
                    decode_time,
                    composition_offset,
                    duration: range.duration,
                    sync: range.flags & SAMPLE_FLAG_IS_NON_SYNC == 0,
                    offset: range.start,
                    size: u32::try_from(range.end.saturating_sub(range.start))
                        .map_err(|_| Error::InvalidInput("sample size leaves the 32-bit range"))?,
                    description_index: range.description_index.unwrap_or(default_description),
                    aux,
                    encryption_group,
                    location: data_reference_location(
                        self.sample_references
                            .get(index)
                            .map_or(&[][..], alloc::vec::Vec::as_slice),
                        description_index,
                    ),
                };
                count = count.saturating_add(1);
                rows.push((index, sample));
                let Some(next_time) = decode_time.checked_add(u64::from(range.duration)) else {
                    return Err(Error::ArithmeticOverflow {
                        what: WHAT_DECODE_TIME_OVERFLOW,
                    });
                };
                decode_time = next_time;
            }
            match cursors.iter_mut().find(|slot| slot.0 == index) {
                Some(slot) => {
                    slot.1 = decode_time;
                    slot.2 = count;
                }
                None => cursors.push((index, decode_time, count)),
            }
            if truncated {
                break;
            }
        }
        let order = self.config.order;
        let tracks = &self.tracks;
        rows.sort_by(|(left_index, left), (right_index, right)| {
            compare_samples(
                order,
                left,
                tracks[*left_index].timescale,
                *left_index,
                right,
                tracks[*right_index].timescale,
                *right_index,
            )
        });
        Ok(ResolvedFragment {
            info: FragmentInfo {
                sequence_number: moof.mfhd.sequence_number,
                moof: state.range,
                tracks: present,
                layout: state.layout.clone().ok_or(Error::InvalidInput(
                    "a resolved fragment carries no recorded layout",
                ))?,
                subsegment_index: self.subsegment_index.clone(),
                level_assignment: self.level_assignment.clone(),
            },
            samples: rows.into_iter().map(|(_, sample)| sample).collect(),
            truncated,
            key_index_width_unsettled,
            regressions,
            repeated,
            cursors,
        })
    }

    /// The next step of a resolved fragment, clearing it once its samples are
    /// exhausted.
    fn next_fragment_step(&mut self) -> Option<FragmentStep> {
        loop {
            {
                let ready = self.ready.as_mut()?;
                if !ready.emitted {
                    ready.emitted = true;
                    return Some(FragmentStep::Fragment(ready.info.clone()));
                }
                if let Some(sample) = ready.samples.get(ready.next).cloned() {
                    ready.next += 1;
                    return Some(FragmentStep::Sample(sample));
                }
            }
            let ready = self.ready.take()?;
            self.last_fragment = Some((ready.info.moof.offset(), ready.samples));
            self.ready = self.ready_queue.pop_front();
        }
    }

    fn at_end(&self, offset: u64) -> bool {
        self.config.total_len.is_none_or(|total| offset >= total)
    }

    /// Whether a sample of this file addresses bytes past the end of the
    /// input. A sample of another file (an external data reference) is not
    /// this file's bytes and is never judged against its length.
    fn lies_outside_file(total_len: Option<u64>, sample: &SampleRef) -> bool {
        sample.location == SampleLocation::ThisFile
            && total_len
                .is_some_and(|total| sample.offset.saturating_add(u64::from(sample.size)) > total)
    }

    fn next_sample(&mut self) -> Result<Option<SampleRef>> {
        let movie = self
            .movie
            .as_ref()
            .ok_or(Error::InvalidInput("samples before moov is parsed"))?;
        let order = self.config.order;
        let tolerated = self.tolerated();
        let total_len = self.config.total_len;
        let mut dropped: Vec<(TrackId, u32)> = Vec::new();
        let mut best: Option<(usize, usize, Timescale, SampleRef)> = None;
        for (slot_index, slot) in self.cursors.iter_mut().enumerate() {
            let info = self
                .tracks
                .get(slot.track_index)
                .ok_or(Error::InvalidInput("unknown track"))?;
            let trak = movie
                .tracks
                .get(slot.track_index)
                .ok_or(Error::UnexpectedBox { expected: "trak" })?;
            let stbl = sample_table(trak).ok_or(Error::UnexpectedBox { expected: "stbl" })?;
            let sample = match slot.state.peek(stbl) {
                Ok(Some(sample)) => sample,
                Ok(None) => continue,
                Err(_) if tolerated => {
                    // The tables describe a sample the walk cannot address:
                    // that track's remaining samples are dropped and said so;
                    // every other track still plays.
                    dropped.push((info.track_id, slot.state.remaining()));
                    continue;
                }
                Err(err) => return Err(err),
            };
            let bases = self
                .sample_references
                .get(slot.track_index)
                .map_or(&[][..], alloc::vec::Vec::as_slice);
            let Some(base) =
                data_reference_bias(bases, &self.identified_media, sample.description_index)
            else {
                // The identified media data box this entry addresses has not
                // been walked yet; a later `Step::Need` pass will find it.
                continue;
            };
            let mut sample = sample;
            let Some(offset) = sample.offset.checked_add(base) else {
                if !tolerated {
                    return Err(Error::ArithmeticOverflow {
                        what: WHAT_SAMPLE_OFFSET_OVERFLOW,
                    });
                }
                self.reports.push_back(
                    overflow_damage(WHAT_SAMPLE_OFFSET_OVERFLOW, *b"dref")
                        .with_track(info.track_id),
                );
                dropped.push((info.track_id, slot.state.remaining()));
                continue;
            };
            sample.offset = offset;
            sample.location = data_reference_location(bases, sample.description_index);
            if bases.contains(&DataReferenceBase::External)
                && Self::lies_outside_file(total_len, &sample)
            {
                if !tolerated {
                    return Err(Error::InvalidInput(
                        "a sample of this file lies beyond the end of the input",
                    ));
                }
                dropped.push((info.track_id, slot.state.remaining()));
                slot.state.abandon();
                continue;
            }
            let replace = match &best {
                None => true,
                Some((_, best_index, best_timescale, best_sample)) => {
                    compare_samples(
                        order,
                        &sample,
                        info.timescale,
                        slot.track_index,
                        best_sample,
                        *best_timescale,
                        *best_index,
                    ) == Ordering::Less
                }
            };
            if replace {
                best = Some((slot_index, slot.track_index, info.timescale, sample));
            }
        }
        for (track, remaining) in dropped {
            self.reports.push_back(dropped_samples(track, remaining));
        }
        let Some((slot_index, track_index, _, sample)) = best else {
            return Ok(None);
        };
        let slot = self
            .cursors
            .get_mut(slot_index)
            .ok_or(Error::InvalidInput("unknown cursor"))?;
        let trak = movie
            .tracks
            .get(track_index)
            .ok_or(Error::UnexpectedBox { expected: "trak" })?;
        let stbl = sample_table(trak).ok_or(Error::UnexpectedBox { expected: "stbl" })?;
        if let Err(err) = slot.state.advance(stbl) {
            if tolerated {
                let remaining = slot.state.remaining();
                let truncated = matches!(err, Error::BufferTooShort(_));
                if truncated {
                    self.warn_truncated_mdat(sample.offset);
                } else {
                    self.reports
                        .push_back(dropped_samples(sample.track, remaining));
                }
                return Ok(None);
            }
            return Err(err);
        }
        Ok(Some(sample))
    }
}

/// Total order over two heads: the configured primary key, ties broken by
/// `moov` track order.
fn compare_samples(
    order: SampleOrder,
    sample: &SampleRef,
    timescale: Timescale,
    track_index: usize,
    other: &SampleRef,
    other_timescale: Timescale,
    other_track_index: usize,
) -> Ordering {
    let primary = match order {
        SampleOrder::DecodeTime => {
            let left = u128::from(sample.decode_time) * u128::from(other_timescale.get());
            let right = u128::from(other.decode_time) * u128::from(timescale.get());
            left.cmp(&right)
        }
        SampleOrder::File => sample.offset.cmp(&other.offset),
    };
    primary.then_with(|| track_index.cmp(&other_track_index))
}

/// One past the sample's last byte.
fn extent(sample: &SampleRef) -> u64 {
    sample.offset.saturating_add(u64::from(sample.size))
}

/// One-based `stsd` entry a sample uses when neither its `tfhd` nor its
/// `trex` names one (ISO/IEC 14496-12:2026 §8.8.7.1).
const DEFAULT_DESCRIPTION_INDEX: u32 = 1;

/// Resolve a track's CENC defaults from the `sinf` of its sample entries,
/// with the `seig` sample groups of its `stbl` (ISO/IEC 23001-7): key rotation
/// is carried per sample, never decrypted here.
fn track_crypto(trak: &TrackBox, raw: &[RawEntry]) -> Result<Option<TrackCrypto>> {
    let mut tenc = None;
    let mut protected = false;
    for entry in raw {
        let Some(sinf) = sinf_of_sample_entry(&entry.body) else {
            continue;
        };
        let parsed = crate::cenc::ProtectionSchemeInfoBox::parse(sinf)?;
        protected |= parsed.scheme_type.as_ref().is_some_and(|scheme| {
            broadcast_core::cenc::CencScheme::from_four_cc(&scheme.scheme_type).is_some()
        });
        if let Some(found) = parsed
            .scheme_info
            .as_ref()
            .and_then(|info| info.tenc.clone())
        {
            tenc = Some(found);
            break;
        }
    }
    if tenc.is_none() && !protected {
        return Ok(None);
    }
    let groups = match sample_table(trak) {
        Some(stbl) => crate::sample_table::stbl_key_groups(stbl)?,
        None => None,
    };
    Ok(Some(TrackCrypto { tenc, groups }))
}

/// One fragment sample's `senc` entry and `seig` group entry.
type FragmentSampleCrypto = (
    Option<SampleAux>,
    Option<alloc::sync::Arc<SampleEncryptionGroupEntry>>,
);

/// One `traf`'s per-sample CENC auxiliary information, from its `senc` box
/// (Common Encryption, de facto), and the `seig` group entry of each sample, one
/// pair per sample of the track fragment.
///
/// A sample's IV width is its `seig` group's `Per_Sample_IV_Size`, else the
/// track's `tenc.default_per_sample_iv_size` (§12.2), the same rule the
/// decrypt path uses. A constant-IV track has no `senc` and yields no
/// per-sample data, and an unprotected track yields none either.
fn fragment_aux(
    traf: &TrackFragmentBox,
    crypto: Option<&TrackCrypto>,
    count: usize,
) -> Result<(Vec<FragmentSampleCrypto>, bool)> {
    let Some(crypto) = crypto else {
        return Ok((
            core::iter::repeat_with(|| (None, None))
                .take(count)
                .collect(),
            true,
        ));
    };
    let fragment_groups =
        crate::seig::KeyGroups::from_bodies(traf.order.iter().filter_map(|child| match child {
            TrafChild::Opaque(opaque) => Some((opaque.box_type, opaque.data.as_slice())),
            _ => None,
        }))?;
    let mut groups = Vec::with_capacity(count);
    for sample in 0..count {
        let sample = u32::try_from(sample)
            .map_err(|_| Error::InvalidInput("fragment sample count leaves 32 bits"))?;
        groups.push(
            crate::seig::fragment_entry_for(
                sample,
                fragment_groups.as_ref(),
                crypto.groups.as_ref(),
            )?
            .cloned(),
        );
    }
    let senc = traf.order.iter().find_map(|child| match child {
        TrafChild::Opaque(opaque) if opaque.box_type == crate::cenc::SENC => Some(opaque),
        _ => None,
    });
    let Some(senc) = senc else {
        return Ok((
            groups.into_iter().map(|group| (None, group)).collect(),
            true,
        ));
    };
    let data = &senc.data;
    if data.len() < FULLBOX_EXTRA_SIZE {
        return Err(Error::BufferTooShort(
            broadcast_core::error::BufferTooShort::new(
                FULLBOX_EXTRA_SIZE,
                data.len(),
                "senc header",
            ),
        ));
    }
    let version_and_flags =
        broadcast_core::wire::Reader::at(data, 0).u32("senc version and flags")?;
    let flags = version_and_flags & crate::box_types::FULLBOX_FLAGS_MASK;
    let default_iv = crypto.default_iv_size();
    let layouts: Vec<crate::cenc::SencLayout<'_>> = groups
        .iter()
        .map(|group| {
            crate::cenc::SencLayout::of(
                group.as_deref(),
                default_iv,
                crate::cenc::KeyIndexWidth::Wide,
            )
        })
        .collect();
    let aux = crate::cenc::read_aux_entries(&data[FULLBOX_EXTRA_SIZE..], flags, &layouts)?;
    let (parsed, width_settled) = (aux.entries, aux.width_settled);
    if parsed.len() < count {
        return Err(Error::InvalidInput(
            "senc has fewer entries than the fragment's samples",
        ));
    }
    Ok((
        parsed
            .into_iter()
            .zip(groups)
            .map(|(mut aux, group)| {
                aux.encryption_group = group.clone();
                (Some(aux), group)
            })
            .collect(),
        width_settled,
    ))
}

/// The track-description facts that live in `mdia`, `trak` and the track's
/// `udta`, gathered once so both track-info builders agree.
#[derive(Default)]
struct TrackDescription {
    extended_language: Option<crate::track_desc::ExtendedLanguageBox>,
    track_groups: Option<crate::track_desc::TrackGroupBox>,
    kinds: Vec<crate::track_desc::KindBox>,
    labels: Vec<crate::audio_boxes::LabelBox>,
    loudness: Option<crate::audio_boxes::LoudnessBox>,
    track_selection: Option<crate::track_desc::TrackSelectionBox>,
    media_header: Option<crate::init_segment::MediaInformationHeader>,
    subtracks: Vec<crate::track_desc::SubTrackBox>,
    hint_information: Option<crate::hint::HintInformationBox>,
    hint_statistics: Option<crate::hint::HintStatisticsBox>,
}

/// The track's decoder pre-roll from its `roll`/`prol` sample group (§10.1).
///
/// A description only applies when the sibling `sbgp` maps at least one sample
/// to it (a description index is one-based; zero means no group).
fn track_pre_roll(trak: &TrackBox) -> Option<u32> {
    let stbl = sample_table(trak)?;
    let mut group: Option<(u32, u32)> = None;
    for child in &stbl.children {
        let StblChild::Opaque(bytes) = child else {
            continue;
        };
        if bytes.len() < BOX_HEADER_MIN_SIZE
            || &bytes[BOX_TYPE_OFFSET..BOX_HEADER_MIN_SIZE] != b"sgpd"
        {
            continue;
        }
        if let Ok(sgpd) = SampleGroupDescriptionBox::parse(bytes.as_slice())
            && let Some(samples) = sgpd
                .entries
                .first()
                .and_then(|entry| entry.pre_roll_samples())
        {
            group = Some((sgpd.grouping_type, samples));
            break;
        }
    }
    let (grouping_type, samples) = group?;
    for child in &stbl.children {
        let StblChild::Opaque(bytes) = child else {
            continue;
        };
        if bytes.len() < BOX_HEADER_MIN_SIZE
            || &bytes[BOX_TYPE_OFFSET..BOX_HEADER_MIN_SIZE] != b"sbgp"
        {
            continue;
        }
        if let Ok(sbgp) = SampleToGroupBox::parse(bytes.as_slice())
            && sbgp.grouping_type == grouping_type
            && sbgp
                .entries
                .iter()
                .any(|entry| entry.group_description_index > 0)
        {
            return Some(samples);
        }
    }
    None
}

/// Attach each track's iTunes gapless facts.
///
/// A per-track item always applies to its own track. A movie-level item is
/// only unambiguous when the file carries one audio track; with several, it is
/// left unapplied rather than guessed at.
fn apply_itunsmpb(tracks: &mut [TrackInfo], metadata: &crate::metadata::MovieMetadata) {
    let movie_item = metadata.movie.itunsmpb();
    let audio: Vec<TrackId> = tracks
        .iter()
        .filter(|track| &track.handler == b"soun")
        .map(|track| track.track_id)
        .collect();
    for track in tracks.iter_mut() {
        let own = metadata
            .tracks
            .iter()
            .find(|(id, _)| *id == track.track_id)
            .and_then(|(_, metadata)| metadata.itunsmpb());
        let from_movie = if audio.len() == 1 && audio[0] == track.track_id {
            movie_item.clone()
        } else {
            None
        };
        track.itunsmpb = own.or(from_movie);
    }
}

fn track_description(trak: &TrackBox, limits: &Limits) -> TrackDescription {
    use crate::metadata::UdtaChild;
    let mut out = TrackDescription {
        extended_language: trak.mdia.as_ref().and_then(|mdia| mdia.elng.clone()),
        media_header: trak
            .mdia
            .as_ref()
            .and_then(|mdia| mdia.minf.as_ref())
            .and_then(|minf| minf.media_header()),
        track_groups: trak.trgr.clone(),
        ..TrackDescription::default()
    };
    let udta = trak
        .opaque
        .iter()
        .find(|child| child.box_type == crate::metadata::udta::UDTA)
        .and_then(|child| crate::metadata::Udta::parse_body(&child.data, limits).ok());
    if let Some(udta) = udta {
        for child in udta.children {
            match child {
                UdtaChild::Kind(kind) => out.kinds.push(kind),
                UdtaChild::Label(label) => out.labels.push(label),
                UdtaChild::Loudness(loudness) => out.loudness = Some(loudness),
                UdtaChild::TrackSelection(selection) => out.track_selection = Some(selection),
                UdtaChild::SubTrack(subtrack) => out.subtracks.push(subtrack),
                UdtaChild::HintInformation(hint) => out.hint_information = Some(*hint),
                UdtaChild::HintStatistics(statistics) => out.hint_statistics = Some(*statistics),
                _ => {}
            }
        }
    }
    out
}

fn build_track_info(
    trak: &TrackBox,
    raw: Vec<RawEntry>,
    registry: Option<&crate::registry::BoxRegistry>,
    limits: &Limits,
) -> Result<TrackInfo> {
    let mdia: &MediaBox = trak
        .mdia
        .as_ref()
        .ok_or(Error::UnexpectedBox { expected: "mdia" })?;
    let mdhd = mdia
        .mdhd
        .as_ref()
        .ok_or(Error::UnexpectedBox { expected: "mdhd" })?;
    let hdlr = mdia
        .hdlr
        .as_ref()
        .ok_or(Error::UnexpectedBox { expected: "hdlr" })?;
    let stsd = mdia
        .minf
        .as_ref()
        .and_then(|minf| minf.stbl.as_ref())
        .and_then(sample_description);
    let mut entries = Vec::with_capacity(raw.len());
    for (index, raw) in raw.into_iter().enumerate() {
        let typed = stsd
            .and_then(|box_| box_.entries.get(index))
            .cloned()
            .and_then(|entry| match entry {
                SampleEntryVariant::Unknown(_) => None,
                known => Some(known),
            });
        // A known four-CC whose `stsd` body failed to parse is kept raw: parse
        // the entry again to recover both its typed form and, when it still
        // fails, the parser's own message for the abandon reason.
        let mut error = None;
        let typed = match typed {
            Some(typed) => Some(typed),
            None => match sample_entry_variant(&raw.body) {
                Ok(SampleEntryVariant::Unknown(_)) => None,
                Ok(known) => Some(known),
                Err(err) => {
                    error = Some(err.to_string());
                    None
                }
            },
        };
        let registered = match registry {
            Some(registry) => registry.parse(Some(STSD), &raw.body, limits)?,
            None => None,
        };
        entries.push(SampleEntryInfo {
            fourcc: raw.fourcc,
            body: raw.body,
            typed,
            error,
            registered,
        });
    }
    let references = match trak.track_references()? {
        Some(reference) => reference.references,
        None => Vec::new(),
    };
    let edits = match trak.edts.as_ref().and_then(|edts| edts.elst.as_ref()) {
        Some(elst) => elst.entries.clone(),
        None => Vec::new(),
    };
    let tapt = trak
        .opaque
        .iter()
        .find(|b| b.box_type == crate::quicktime::aperture::TAPT)
        .and_then(|b| crate::quicktime::TrackApertureModeDimensionsBox::parse_body(&b.data).ok());
    let preload = trak
        .opaque
        .iter()
        .find(|b| b.box_type == crate::quicktime::preload::LOAD)
        .and_then(|b| crate::quicktime::PreloadBox::parse_body(&b.data).ok());
    let desc = track_description(trak, limits);
    Ok(TrackInfo {
        track_id: trak.tkhd.track_id,
        handler: hdlr.handler_type,
        timescale: mdhd.timescale.ok_or_else(zero_timescale)?,
        duration: mdhd.duration,
        header: trak.tkhd.clone(),
        references,
        edits,
        entries,
        tapt,
        preload,
        extended_language: desc.extended_language,
        track_groups: desc.track_groups,
        kinds: desc.kinds,
        labels: desc.labels,
        loudness: desc.loudness,
        track_selection: desc.track_selection,
        media_header: desc.media_header,
        subtracks: desc.subtracks,
        pre_roll: track_pre_roll(trak),
        itunsmpb: None,
        hint_information: desc.hint_information,
        hint_statistics: desc.hint_statistics,
        encryption_groups: Vec::new(),
    })
}

/// One track's `stbl` box, from the supplied `moov` bytes.
fn track_stbl<'a>(moov: &'a [u8], track_index: usize, limits: &Limits) -> Result<Option<&'a [u8]>> {
    track_minf_child(moov, track_index, b"stbl", limits)
}

/// One track's `dref` box (`minf`/`dinf`/`dref`), bytes in `moov`.
fn track_dref<'a>(moov: &'a [u8], track_index: usize, limits: &Limits) -> Result<Option<&'a [u8]>> {
    let Some(dinf) = track_minf_child(moov, track_index, b"dinf", limits)? else {
        return Ok(None);
    };
    child(parse_box(dinf)?.0.body, b"dref", STSD_DEPTH, limits)
}

/// One child of a track's `minf`, bytes in `moov`.
fn track_minf_child<'a>(
    moov: &'a [u8],
    track_index: usize,
    fourcc: &[u8; BOX_TYPE_SIZE],
    limits: &Limits,
) -> Result<Option<&'a [u8]>> {
    let movie = parse_box(moov)?.0;
    let Some(trak) = nth_child(movie.body, b"trak", track_index, TRAK_DEPTH, limits)? else {
        return Ok(None);
    };
    let trak_body = parse_box(trak)?.0.body;
    let Some(mdia) = child(trak_body, b"mdia", MDIA_DEPTH, limits)? else {
        return Ok(None);
    };
    let mdia_body = parse_box(mdia)?.0.body;
    let Some(minf) = child(mdia_body, b"minf", MINF_DEPTH, limits)? else {
        return Ok(None);
    };
    let minf_body = parse_box(minf)?.0.body;
    child(minf_body, fourcc, STBL_DEPTH, limits)
}

/// The byte range of one track's `trak` box, for a report that names it.
fn trak_range(
    moov: &[u8],
    track_index: usize,
    limits: &Limits,
    base_offset: u64,
) -> Option<ByteRange> {
    let movie = parse_box(moov).ok()?.0;
    let trak = nth_child(movie.body, b"trak", track_index, TRAK_DEPTH, limits).ok()??;
    let base = moov.as_ptr() as usize;
    let delta = (trak.as_ptr() as usize).checked_sub(base)?;
    Some(ByteRange::new(
        base_offset.saturating_add(u64::try_from(delta).unwrap_or(u64::MAX)),
        u64::try_from(trak.len()).unwrap_or(u64::MAX),
    ))
}

/// The byte range of one track's `stbl` box, for a report that names it.
fn stbl_range(
    moov: &[u8],
    track_index: usize,
    limits: &Limits,
    base_offset: u64,
) -> Option<ByteRange> {
    range_in(
        moov,
        track_stbl(moov, track_index, limits).ok()??,
        base_offset,
    )
}

/// The byte range of one track's `dref` box, for a report that names it.
fn dref_range(
    moov: &[u8],
    track_index: usize,
    limits: &Limits,
    base_offset: u64,
) -> Option<ByteRange> {
    range_in(
        moov,
        track_dref(moov, track_index, limits).ok()??,
        base_offset,
    )
}

/// Where `inner`, a slice of `moov`, lies in the file.
fn range_in(moov: &[u8], inner: &[u8], base_offset: u64) -> Option<ByteRange> {
    let base = moov.as_ptr() as usize;
    let delta = (inner.as_ptr() as usize).checked_sub(base)?;
    Some(ByteRange::new(
        base_offset.saturating_add(u64::try_from(delta).unwrap_or(u64::MAX)),
        u64::try_from(inner.len()).unwrap_or(u64::MAX),
    ))
}

/// The bytes a `stsd` entry is carried as. An entry that states more than the
/// table holds (or runs to the end with `size == 0`) is carried with an
/// explicit `size` equal to the bytes actually present and its `usertype`
/// kept, so the carried bytes walk cleanly as one box: `size == 0` is legal
/// only for a last top-level box (ISO/IEC 14496-12:2026 §4.2), never inside
/// `stsd`. Nothing is dropped; the overrun is reported separately.
fn carried_entry(item: &BoxItem<'_>) -> Vec<u8> {
    let fits = item.header.size != 0
        && usize::try_from(item.header.size).is_ok_and(|declared| declared <= item.bytes.len());
    if fits {
        return item.bytes.to_vec();
    }
    let tail = item
        .bytes
        .get(item.header.header_size()..)
        .unwrap_or_default();
    let usertype = item.header.usertype.as_ref().map_or(&[][..], |u| &u[..]);
    let compact = BOX_HEADER_MIN_SIZE + usertype.len() + tail.len();
    let total = crate::box_types::box_len(compact);
    let mut out = alloc::vec![0u8; total];
    let Ok(written) =
        crate::box_types::write_box_header(&mut out, &item.header.box_type.get(), total)
    else {
        return item.bytes.to_vec();
    };
    out[written..written + usertype.len()].copy_from_slice(usertype);
    out[written + usertype.len()..].copy_from_slice(tail);
    out
}

fn raw_stsd_entries(
    moov: &[u8],
    track_index: usize,
    limits: &Limits,
    base_offset: u64,
) -> Result<Vec<RawEntry>> {
    let Some(stbl) = track_stbl(moov, track_index, limits)? else {
        return Ok(Vec::new());
    };
    let stbl_body = parse_box(stbl)?.0.body;
    let stsd = child(stbl_body, b"stsd", STSD_DEPTH, limits)?
        .ok_or(Error::UnexpectedBox { expected: "stsd" })?;
    let stsd_body = parse_box(stsd)?.0.body;
    let count = usize::try_from(
        broadcast_core::wire::Reader::at(stsd_body, STSD_ENTRY_COUNT_OFFSET)
            .u32("stsd entry_count")?,
    )
    .unwrap_or(usize::MAX);
    let entries_start = STSD_ENTRY_COUNT_OFFSET + core::mem::size_of::<u32>();
    let entries = stsd_body.get(entries_start..).unwrap_or(&[]);
    let base = moov.as_ptr() as usize;
    let mut out = Vec::new();
    for item in BoxIter::clamped(entries).take(count) {
        let Ok(item) = item else {
            break;
        };
        let offset = base_offset
            .saturating_add(u64::try_from(item.bytes.as_ptr() as usize - base).unwrap_or(u64::MAX));
        out.push(RawEntry {
            fourcc: item.four_cc(),
            body: carried_entry(&item),
            offset,
        });
    }
    Ok(out)
}

fn child<'a>(
    body: &'a [u8],
    fourcc: &[u8; BOX_TYPE_SIZE],
    depth: u32,
    limits: &Limits,
) -> Result<Option<&'a [u8]>> {
    check_depth(depth, limits)?;
    for item in BoxIter::new(body) {
        let item = item?;
        if item.header.box_type.is(fourcc) {
            return Ok(Some(item.bytes));
        }
    }
    Ok(None)
}

fn nth_child<'a>(
    body: &'a [u8],
    fourcc: &[u8; BOX_TYPE_SIZE],
    index: usize,
    depth: u32,
    limits: &Limits,
) -> Result<Option<&'a [u8]>> {
    check_depth(depth, limits)?;
    let mut seen = 0usize;
    for item in BoxIter::new(body) {
        let item = item?;
        if item.header.box_type.is(fourcc) {
            if seen == index {
                return Ok(Some(item.bytes));
            }
            seen += 1;
        }
    }
    Ok(None)
}

fn check_depth(depth: u32, limits: &Limits) -> Result<()> {
    if depth > limits.max_depth {
        return Err(Error::limit_exceeded(
            "box tree depth",
            u64::from(limits.max_depth),
            u64::from(depth),
        ));
    }
    Ok(())
}

/// Four-CC of the sample description box.
const STSD: [u8; BOX_TYPE_SIZE] = *b"stsd";

impl Reader {
    fn check_opaque_stsd(&mut self, trak: &TrackBox, raw: &[RawEntry]) -> Result<()> {
        let Some(stbl) = sample_table(trak) else {
            return Ok(());
        };
        let failed = stbl.children.iter().any(|child| match child {
            StblChild::Opaque(bytes)
                if bytes.len() >= BOX_HEADER_MIN_SIZE
                    && bytes[BOX_TYPE_OFFSET..BOX_HEADER_MIN_SIZE] == STSD =>
            {
                opaque_stsd_has_body(bytes)
            }
            StblChild::Stsd(stsd) => stsd.entries.iter().enumerate().any(|(index, entry)| {
                matches!(entry, SampleEntryVariant::Unknown(opaque) if opaque.to_end)
                    && raw.get(index).is_some_and(|raw| {
                        crate::init_segment::sample_entry_variant(&raw.body).is_err()
                    })
            }),
            _ => false,
        });
        if !failed {
            return Ok(());
        }
        if self.tolerated() {
            let (fourcc, offset) = raw.first().map_or(([0u8; BOX_TYPE_SIZE], 0), |entry| {
                (entry.fourcc, entry.offset)
            });
            self.warn(Warning::UnparseableSampleEntry { fourcc, offset });
            Ok(())
        } else {
            Err(Error::InvalidInput(
                "a known sample-entry four-CC did not parse",
            ))
        }
    }

    /// Report the TN2162 extensions an uncompressed Y'CbCr entry lacks, in
    /// every mode: a missing extension is a finding, never a refusal.
    fn check_uncompressed_ycbcr(&mut self, trak: &TrackBox, raw: &[RawEntry]) {
        let Some(stsd) = trak
            .mdia
            .as_ref()
            .and_then(|mdia| mdia.minf.as_ref())
            .and_then(|minf| minf.stbl.as_ref())
            .and_then(sample_description)
        else {
            return;
        };
        for (index, entry) in stsd.entries.iter().enumerate() {
            let SampleEntryVariant::QuickTimeVideo(video) = entry else {
                continue;
            };
            let offset = raw.get(index).map_or(0, |entry| entry.offset);
            for finding in video.uncompressed_ycbcr_findings() {
                self.warn(Warning::UncompressedYCbCrExtensionMissing {
                    fourcc: video.codec_type(),
                    finding,
                    offset,
                });
            }
        }
    }

    /// Report a `chan` atom that states more channel descriptions than it
    /// holds, in every mode: the atom is read as it is.
    fn check_channel_layout(&mut self, trak: &TrackBox, raw: &[RawEntry]) {
        let Some(stsd) = trak
            .mdia
            .as_ref()
            .and_then(|mdia| mdia.minf.as_ref())
            .and_then(|minf| minf.stbl.as_ref())
            .and_then(sample_description)
        else {
            return;
        };
        for (index, entry) in stsd.entries.iter().enumerate() {
            let Some(chan) = entry.quicktime_channel_layout() else {
                continue;
            };
            if chan.descriptions_truncated() {
                self.warn(Warning::ChannelLayoutTruncated {
                    declared: chan.declared_description_count(),
                    held: u32::try_from(chan.descriptions().len()).unwrap_or(u32::MAX),
                    offset: raw.get(index).map_or(0, |entry| entry.offset),
                });
            }
        }
    }

    fn check_wave_esds(&mut self, trak: &TrackBox, raw: &[RawEntry]) -> Result<()> {
        let Some(stsd) = trak
            .mdia
            .as_ref()
            .and_then(|mdia| mdia.minf.as_ref())
            .and_then(|minf| minf.stbl.as_ref())
            .and_then(sample_description)
        else {
            return Ok(());
        };
        for (index, entry) in stsd.entries.iter().enumerate() {
            let SampleEntryVariant::Mp4a(mp4a) = entry else {
                continue;
            };
            let Some(wave) = mp4a.wave() else {
                continue;
            };
            if wave.esds.is_some() {
                continue;
            }
            let offset = raw.get(index).map_or(0, |entry| entry.offset);
            if self.tolerated() {
                self.warn(Warning::WaveWithoutEsds { offset });
            } else {
                return Err(Error::UnexpectedBox {
                    expected: "esds in an mp4a wave atom",
                });
            }
        }
        Ok(())
    }
}

/// Deepest container nesting the moov sanitizer descends.
const SANITIZE_MAX_DEPTH: u32 = 16;

/// Offset of the byte after a `meta` box's FullBox header.
const META_BODY_START: usize = BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE;

/// Container four-CCs the permissive `moov` sanitizer descends.
const SANITIZE_CONTAINERS: &[[u8; BOX_TYPE_SIZE]] = &[
    *b"moov", *b"trak", *b"mdia", *b"minf", *b"stbl", *b"dinf", *b"edts", *b"udta", *b"mvex",
];

/// The `meta` box that carries a four-byte FullBox header before its children.
const META: [u8; BOX_TYPE_SIZE] = *b"meta";

/// Repair the faults a permissive `moov` walk tolerates.
fn sanitize_moov(data: &mut [u8], base: u64, warnings: &mut Vec<Warning>) {
    // The `moov`'s own size field may be the damaged one: the walk clamped the
    // box to the bytes the input holds, so the bytes are made to say the same.
    if data.len() >= BOX_HEADER_MIN_SIZE {
        let Ok(declared) = broadcast_core::wire::Reader::at(data, 0).u32("moov size") else {
            return;
        };
        let len = u32::try_from(data.len()).unwrap_or(u32::MAX);
        if declared != 0 && declared != 1 && declared > len {
            let mut fourcc = [0u8; BOX_TYPE_SIZE];
            fourcc.copy_from_slice(&data[BOX_TYPE_OFFSET..BOX_HEADER_MIN_SIZE]);
            data[0..BOX_TYPE_OFFSET].copy_from_slice(&len.to_be_bytes());
            warnings.push(Warning::ClampedBox {
                box_type: fourcc,
                offset: base,
            });
        }
    }
    let body_start = crate::box_types::BoxHeader::parse(data)
        .map(|header| header.header_size())
        .unwrap_or(BOX_HEADER_MIN_SIZE);
    clamp_children(data, body_start, data.len(), base, warnings, 0);
}

fn clamp_children(
    data: &mut [u8],
    start: usize,
    end: usize,
    base: u64,
    warnings: &mut Vec<Warning>,
    depth: u32,
) {
    if depth > SANITIZE_MAX_DEPTH {
        return;
    }
    let mut at = start;
    while at + BOX_HEADER_MIN_SIZE <= end {
        let Ok(size) = broadcast_core::wire::Reader::at(data, at).u32("box size") else {
            return;
        };
        if size == 0 {
            return;
        }
        if size == 1 {
            return;
        }
        let mut size = usize::try_from(size).unwrap_or(usize::MAX);
        if size < BOX_HEADER_MIN_SIZE {
            return;
        }
        let mut fourcc = [0u8; BOX_TYPE_SIZE];
        fourcc.copy_from_slice(&data[at + BOX_TYPE_OFFSET..at + BOX_HEADER_MIN_SIZE]);
        if at.saturating_add(size) > end {
            let clamped = end.saturating_sub(at);
            let Ok(clamped32) = u32::try_from(clamped) else {
                return;
            };
            data[at..at + BOX_TYPE_OFFSET].copy_from_slice(&clamped32.to_be_bytes());
            warnings.push(Warning::ClampedBox {
                box_type: fourcc,
                offset: base.saturating_add(u64::try_from(at).unwrap_or(u64::MAX)),
            });
            size = clamped;
        }
        let child_body = if fourcc == META {
            at + META_BODY_START
        } else {
            at + BOX_HEADER_MIN_SIZE
        };
        if SANITIZE_CONTAINERS.contains(&fourcc) || fourcc == META {
            clamp_children(data, child_body, at + size, base, warnings, depth + 1);
        }
        at = at.saturating_add(size);
    }
}

/// Locate a child box of a visual sample entry by four-CC. The visual sample
/// entry header is `visual_sample_entry_header_len()` bytes after the box
/// header (ISO/IEC 14496-12:2026 §12.1.3).
fn find_entry_child(entry: &[u8], fourcc: &[u8; BOX_TYPE_SIZE]) -> Option<Vec<u8>> {
    let start =
        BOX_HEADER_MIN_SIZE + crate::sample_entries::VisualSampleEntryFields::serialized_len();
    let mut cursor = start;
    while cursor + BOX_HEADER_MIN_SIZE <= entry.len() {
        let size = usize::try_from(
            broadcast_core::wire::Reader::at(entry, cursor)
                .u32("entry child size")
                .ok()?,
        )
        .ok()?;
        if size < BOX_HEADER_MIN_SIZE || cursor + size > entry.len() {
            return None;
        }
        let typ = &entry[cursor + BOX_TYPE_OFFSET..cursor + BOX_HEADER_MIN_SIZE];
        if typ == fourcc {
            return Some(entry[cursor..cursor + size].to_vec());
        }
        cursor += size;
    }
    None
}

#[cfg(test)]
mod image_sequence_entry_tests {
    use super::find_entry_child;
    use broadcast_core::{Parse, Serialize};

    #[test]
    fn every_clause_7_sample_entry_child_is_found() {
        let constraints = crate::image_sequence::CodingConstraintsBox::new(true, true, 2);
        let auxiliary = crate::image_sequence::AuxiliaryTypeInfoBox::new(b"urn:example:aux");
        let mut entry = alloc::vec![0u8; crate::sample_entries::VisualSampleEntryFields::serialized_len()
            + crate::box_types::BOX_HEADER_MIN_SIZE];
        entry.extend_from_slice(&constraints.try_to_bytes().expect("ccst"));
        entry.extend_from_slice(&auxiliary.try_to_bytes().expect("auxi"));
        let ccst = find_entry_child(&entry, &crate::image_sequence::CCST).expect("ccst");
        assert_eq!(
            crate::image_sequence::CodingConstraintsBox::parse(&ccst).expect("parse"),
            constraints
        );
        let auxi = find_entry_child(&entry, &crate::image_sequence::AUXI).expect("auxi");
        assert_eq!(
            crate::image_sequence::AuxiliaryTypeInfoBox::parse(&auxi).expect("parse"),
            auxiliary
        );
        assert!(find_entry_child(&entry, b"ispe").is_none());
    }
}
