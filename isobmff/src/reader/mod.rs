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

use alloc::collections::{BTreeMap, VecDeque};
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
    MovieFragmentBox, SAMPLE_FLAG_IS_NON_SYNC, TFHD_DURATION_IS_EMPTY, TrackFragmentBox, TrafChild,
    apply_trex_defaults,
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
const WHAT_OVER_CAP: &str = "boxes-over-limit";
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
    .with_byte_range(crate::reader::helpers::to_core_range(ByteRange::new(
        offset, 0,
    )))
}

/// The report for the children of one structure left out because its box
/// budget was spent: one for all of them, the number of boxes skipped its count.
fn over_cap(
    box_type: [u8; BOX_TYPE_SIZE],
    offset: u64,
    skipped: u64,
) -> broadcast_core::damage::Damage {
    broadcast_core::damage::Damage::new(
        broadcast_core::damage::DamageKind::LimitReached,
        broadcast_core::damage::Severity::Degraded,
        WHAT_OVER_CAP,
    )
    .with_fourcc(box_type)
    .with_byte_range(crate::reader::helpers::to_core_range(ByteRange::new(
        offset, 0,
    )))
    .with_count(skipped)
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
    let mut damage = broadcast_core::damage::Damage::new(
        broadcast_core::damage::DamageKind::TimelineRepaired,
        broadcast_core::damage::Severity::Informational,
        WHAT_DURATION_DERIVED,
    )
    .with_fourcc(fourcc);
    if let Ok(end) = i64::try_from(duration) {
        damage = damage.with_media_time(broadcast_core::damage::MediaTimeRange::new(
            timescale, 0, end,
        ));
    }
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

mod helpers;
mod scan;
mod state;
mod types;
use helpers::*;
mod fragment_resolve;
mod fragment_scan;
mod track;
use track::*;
mod sanitize;
use sanitize::*;

pub use state::*;
pub use types::*;

#[cfg(test)]
mod tests;
