//! The write-back layout of a movie fragment: which `tfhd`/`trun` fields a
//! source states, how its runs split, the child order, and the forms of the
//! index boxes around the fragments.
//!
//! ISO/IEC 14496-12:2026 §8.8.3 (`traf`), §8.8.7 (`tfhd`), §8.8.8 (`trun`),
//! §8.8.9-§8.8.11 (`mfra`/`tfra`/`mfro`) and §8.14.3 (`sidx`)
//! (`private/specs-verified/mpeg/isobmff/fragment-boxes.md`,
//! `private/specs-verified/mpeg/isobmff/sidx.md`).
//!
//! A fragment's *content* (which samples, when, how big) is the plan's
//! business; its *layout* — whether a duration lives in every `trun` record or
//! once in the `tfhd`, whether the run is addressed from the `moof` or from an
//! explicit `base_data_offset`, where the opaque children sit — is the
//! muxer's. Files written by ffmpeg, GPAC, Bento4 and Shaka Packager disagree
//! on all of it, so [`crate::reader::FragmentInfo`] carries one of these per
//! fragment and the writer reproduces it byte for byte.
//!
//! Every offset a layout holds is **relative** (`base_data_offset` to the
//! `moof`'s first byte, `trun.data_offset` and `sidx`/`tfra` entries are
//! recomputed from the written positions), so a fragment moved to a different
//! file offset still describes itself correctly.

use crate::box_support::OpaqueBox;
use crate::error::{Error, Result};
use crate::movie_fragment::{
    MoofChild, MovieFragmentBox, SAMPLE_FLAGS_NON_SYNC, SAMPLE_FLAGS_SYNC,
    TRUN_SAMPLE_COMPOSITION_TIME_OFFSET_PRESENT, TRUN_SAMPLE_DURATION_PRESENT,
    TRUN_SAMPLE_FLAGS_PRESENT, TRUN_SAMPLE_SIZE_PRESENT, TrackFragmentHeaderBox, TrafChild,
};
use alloc::sync::Arc;
use alloc::vec::Vec;
use broadcast_core::ids::TrackId;
use broadcast_core::timescale::Timescale;

/// The sample flags a sample's sync flag stands for (§8.8.8.3): a sync sample
/// states `sample_depends_on = 2` (an I frame), a non-sync one the
/// `sample_is_non_sync_sample` bit.
#[must_use]
pub(crate) fn sample_flags(sync: bool) -> u32 {
    if sync {
        SAMPLE_FLAGS_SYNC
    } else {
        SAMPLE_FLAGS_NON_SYNC
    }
}

/// Which per-sample fields a `trun`'s records carry (§8.8.8.2).
///
/// `trun` is flag-driven and fixed-width: a field is either present in every
/// record or in none, and a field that is absent takes its value from the
/// `tfhd` default (then `trex`), never from the previous record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct RunFields {
    /// `sample_duration` present.
    pub duration: bool,
    /// `sample_size` present.
    pub size: bool,
    /// `sample_flags` present.
    pub flags: bool,
    /// `sample_composition_time_offset` present.
    pub composition_offset: bool,
}

impl RunFields {
    /// The fields a `tr_flags` word states.
    #[must_use]
    pub fn from_flags(tr_flags: u32) -> Self {
        Self {
            duration: tr_flags & TRUN_SAMPLE_DURATION_PRESENT != 0,
            size: tr_flags & TRUN_SAMPLE_SIZE_PRESENT != 0,
            flags: tr_flags & TRUN_SAMPLE_FLAGS_PRESENT != 0,
            composition_offset: tr_flags & TRUN_SAMPLE_COMPOSITION_TIME_OFFSET_PRESENT != 0,
        }
    }

    /// The `tr_flags` bits these fields stand for.
    #[must_use]
    pub fn flags(self) -> u32 {
        let mut bits = 0;
        if self.duration {
            bits |= TRUN_SAMPLE_DURATION_PRESENT;
        }
        if self.size {
            bits |= TRUN_SAMPLE_SIZE_PRESENT;
        }
        if self.flags {
            bits |= TRUN_SAMPLE_FLAGS_PRESENT;
        }
        if self.composition_offset {
            bits |= TRUN_SAMPLE_COMPOSITION_TIME_OFFSET_PRESENT;
        }
        bits
    }
}

/// One `trun` of a recorded fragment: its version, the fields its records
/// carry, whether it states its own `data_offset`/`first_sample_flags`, and
/// how many samples it holds.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct RunLayout {
    /// `trun` version (§8.8.8.2): 0 makes the composition offset unsigned.
    pub version: u8,
    /// The per-sample fields every record carries.
    pub fields: RunFields,
    /// Whether the run states a `data_offset` (recomputed on write).
    pub data_offset: bool,
    /// `first_sample_flags`: the flags of the run's first sample, when the
    /// `tfhd` default does not describe it.
    pub first_sample_flags: Option<u32>,
    /// The `sample_flags` word each sample of the run states, in order, when
    /// the run carries them per sample; empty otherwise. The writer repeats
    /// each word as stated while the sample's sync state agrees with it.
    pub sample_flags: Vec<u32>,
    /// `sample_count`.
    pub sample_count: usize,
    /// Bytes past the run's declared sample records, carried verbatim so a
    /// rewrite reproduces the source's `trun` (§8.8.8.2).
    pub trailing: Vec<u8>,
}

/// One `tfhd` of a recorded fragment: its non-presence flags, which optional
/// fields it states, and its `base_data_offset` measured from the `moof`'s
/// first byte.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct TrackFragmentHeaderLayout {
    /// The flags other than the five field-presence bits, which are derived
    /// from the `Option`s below (`default-base-is-moof`, `duration-is-empty`).
    pub flags: u32,
    /// `base_data_offset` relative to the `moof`'s first byte.
    pub base_data_offset: Option<i64>,
    /// `sample_description_index` (one-based).
    pub sample_description_index: Option<u32>,
    /// `default_sample_duration`.
    pub default_sample_duration: Option<u32>,
    /// `default_sample_size`.
    pub default_sample_size: Option<u32>,
    /// `default_sample_flags`.
    pub default_sample_flags: Option<u32>,
}

impl TrackFragmentHeaderLayout {
    /// The layout `tfhd` states, with its absolute base moved to a `moof`
    /// relative one.
    pub fn from_tfhd(tfhd: &TrackFragmentHeaderBox, moof_offset: u64) -> Result<Self> {
        let base_data_offset = match tfhd.base_data_offset {
            None => None,
            Some(absolute) => {
                let relative = base_offset_delta(absolute, moof_offset)?;
                Some(relative)
            }
        };
        Ok(Self {
            flags: tfhd.flags & !TFHD_FIELD_PRESENCE_BITS,
            base_data_offset,
            sample_description_index: tfhd.sample_description_index,
            default_sample_duration: tfhd.default_sample_duration,
            default_sample_size: tfhd.default_sample_size,
            default_sample_flags: tfhd.default_sample_flags,
        })
    }
}

/// The five `tfhd` flag bits whose value lives in a field rather than in the
/// flags word (§8.8.7.1).
pub(crate) const TFHD_FIELD_PRESENCE_BITS: u32 =
    crate::movie_fragment::TFHD_BASE_DATA_OFFSET_PRESENT
        | crate::movie_fragment::TFHD_SAMPLE_DESCRIPTION_INDEX_PRESENT
        | crate::movie_fragment::TFHD_DEFAULT_SAMPLE_DURATION_PRESENT
        | crate::movie_fragment::TFHD_DEFAULT_SAMPLE_SIZE_PRESENT
        | crate::movie_fragment::TFHD_DEFAULT_SAMPLE_FLAGS_PRESENT;

/// An absolute `base_data_offset` as its distance from the `moof`'s first
/// byte.
fn base_offset_delta(absolute: u64, moof_offset: u64) -> Result<i64> {
    let absolute = i64::try_from(absolute).map_err(|_| {
        Error::InvalidInput("tfhd.base_data_offset is past the signed 64-bit range")
    })?;
    let moof = i64::try_from(moof_offset)
        .map_err(|_| Error::InvalidInput("moof offset is past the signed 64-bit range"))?;
    absolute
        .checked_sub(moof)
        .ok_or(Error::InvalidInput("tfhd.base_data_offset delta overflows"))
}

/// One `traf` of a recorded fragment.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct TrackFragmentLayout {
    /// `tfhd.track_ID`.
    pub track_id: TrackId,
    /// The `tfhd`'s field choices.
    pub tfhd: TrackFragmentHeaderLayout,
    /// `tfdt` version (§8.8.12), meaningful only when `children` lists a
    /// [`TrafChild::Tfdt`].
    pub tfdt_version: u8,
    /// The `base_media_decode_time` the `tfdt` stated, when the source had one.
    /// A track fragment with no sample carries no other trace of its time, and
    /// the next fragment without a `tfdt` continues from it.
    pub base_decode_time: Option<u64>,
    /// The `trun`s, in the order they appear in `children`.
    pub runs: Vec<RunLayout>,
    /// Every `traf` child in wire order, opaque ones (`sdtp`, `sbgp`, `sgpd`,
    /// `senc`, `saiz`, `saio`, `subs`, a `uuid`) included.
    pub children: Vec<TrafChild>,
}

impl TrackFragmentLayout {
    /// The layout one parsed `traf` states.
    fn from_traf(traf: &crate::movie_fragment::TrackFragmentBox, moof_offset: u64) -> Result<Self> {
        let runs = traf
            .trun
            .iter()
            .map(|trun| RunLayout {
                version: trun.version,
                fields: RunFields::from_flags(trun.effective_flags()),
                data_offset: trun.data_offset.is_some(),
                first_sample_flags: trun.first_sample_flags,
                sample_flags: trun
                    .samples
                    .iter()
                    .filter_map(|sample| sample.sample_flags)
                    .collect(),
                sample_count: trun.samples.len(),
                trailing: trun.trailing().to_vec(),
            })
            .collect();
        Ok(Self {
            track_id: traf.tfhd.track_id,
            tfhd: TrackFragmentHeaderLayout::from_tfhd(&traf.tfhd, moof_offset)?,
            tfdt_version: traf.tfdt.map_or(0, |tfdt| tfdt.version()),
            base_decode_time: traf.tfdt.map(|tfdt| tfdt.base_media_decode_time()),
            runs,
            children: traf.order.clone(),
        })
    }
}

/// Where a fragment's `mdat` sits relative to its `moof`.
///
/// A fragment normally writes `moof` then `mdat`. Some hybrid files write the
/// media first, so each `moof` addresses the `mdat` just before it through a
/// `base_data_offset` or a negative `data_offset` (§8.8.7, §8.8.8).
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub enum MediaPlacement {
    /// `moof` then `mdat`.
    #[default]
    AfterMoof,
    /// `mdat` then `moof`.
    BeforeMoof,
}

impl MediaPlacement {
    /// The placement's stable label.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::AfterMoof => "after-moof",
            Self::BeforeMoof => "before-moof",
        }
    }
}

broadcast_core::impl_spec_display!(MediaPlacement);

/// One fragment's layout: what [`crate::reader::Step::Fragment`] reports and
/// what the writer reproduces.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct FragmentLayout {
    /// `mfhd.sequence_number` (§8.8.2) the source states. The writer's
    /// [`FragmentOptions::sequence_number`](crate::writer::FragmentOptions)
    /// is what it writes, so a caller copying a source sets both.
    pub sequence_number: u32,
    /// The `traf`s, in the order they appear in `children`.
    pub tracks: Vec<TrackFragmentLayout>,
    /// Every `moof` child in wire order.
    pub children: Vec<MoofChild>,
    /// Whether the fragment's `mdat` follows or precedes its `moof`.
    pub media: MediaPlacement,
    /// The top-level boxes between the previous fragment's media and this
    /// fragment's first box (`styp`, `prft`, a `free` pad): everything the
    /// caller's own event/`styp` arguments do not already state.
    pub before: Vec<OpaqueBox>,
    /// The top-level boxes between a media-first fragment's `mdat` and its
    /// `moof` (`prft`, `emsg`, a `free` pad). Empty when the fragment's `moof`
    /// comes first.
    pub between: Vec<OpaqueBox>,
}

impl FragmentLayout {
    /// The layout without the `traf` of a track the movie never declared.
    ///
    /// The reader reports such a `traf` ([`Warning::UndeclaredTrack`](crate::reader::Warning))
    /// but delivers none of its samples, so a rewrite cannot carry it; the
    /// remaining `traf` are renumbered in the child order.
    #[must_use]
    pub fn without_undeclared(mut self, declared: &[TrackId]) -> Self {
        let kept: Vec<bool> = self
            .tracks
            .iter()
            .map(|track| declared.contains(&track.track_id))
            .collect();
        if kept.iter().all(|keep| *keep) {
            return self;
        }
        let mut renumbered = Vec::with_capacity(kept.len());
        let mut next = 0usize;
        for keep in &kept {
            renumbered.push(keep.then(|| {
                next += 1;
                next - 1
            }));
        }
        let mut position = 0usize;
        self.tracks.retain(|_| {
            position += 1;
            kept[position - 1]
        });
        self.children = self
            .children
            .into_iter()
            .filter_map(|child| match child {
                MoofChild::Traf(index) => match renumbered.get(index) {
                    Some(Some(new)) => Some(MoofChild::Traf(*new)),
                    Some(None) => None,
                    None => Some(MoofChild::Traf(index)),
                },
                other => Some(other),
            })
            .collect();
        self
    }

    /// The layout with each track's runs cut to the samples that were
    /// delivered: a fragment whose `mdat` ends early states more samples than
    /// the input holds, and a rewrite can carry only the ones it has. Runs
    /// are cut in `traf` order; a run left with no sample stays, so the child
    /// order still lists every run.
    #[must_use]
    pub fn truncated_to(mut self, delivered: &[(TrackId, usize)]) -> Self {
        self.truncate_to(delivered);
        self
    }

    /// Apply [`Self::truncated_to`] in place to a layout the caller owns.
    pub(crate) fn truncate_to(&mut self, delivered: &[(TrackId, usize)]) {
        let mut left: Vec<(TrackId, usize)> = delivered.to_vec();
        for track in &mut self.tracks {
            let remaining = left
                .iter_mut()
                .find(|(id, _)| *id == track.track_id)
                .map(|(_, count)| count);
            let Some(remaining) = remaining else {
                for run in &mut track.runs {
                    run.sample_count = 0;
                    run.sample_flags.clear();
                }
                continue;
            };
            for run in &mut track.runs {
                let take = run.sample_count.min(*remaining);
                run.sample_count = take;
                run.sample_flags.truncate(take);
                *remaining -= take;
            }
        }
    }

    /// Cut a shared layout in place, copying only when another handle exists.
    pub(crate) fn truncate_shared(layout: &mut Arc<Self>, delivered: &[(TrackId, usize)]) {
        Arc::make_mut(layout).truncate_to(delivered);
    }

    /// The layout a parsed `moof` states, recorded at the absolute offset it
    /// was read from so an explicit `base_data_offset` becomes relative.
    pub fn from_moof(moof: &MovieFragmentBox, moof_offset: u64) -> Result<Self> {
        let mut tracks = Vec::with_capacity(moof.traf.len());
        for traf in &moof.traf {
            tracks.push(TrackFragmentLayout::from_traf(traf, moof_offset)?);
        }
        Ok(Self {
            sequence_number: moof.mfhd.sequence_number,
            tracks,
            children: moof.order.clone(),
            media: MediaPlacement::AfterMoof,
            before: Vec::new(),
            between: Vec::new(),
        })
    }

    /// The `traf` a `track_id` states in this fragment.
    #[must_use]
    pub fn track(&self, track_id: TrackId) -> Option<&TrackFragmentLayout> {
        self.tracks.iter().find(|track| track.track_id == track_id)
    }

    /// The compact layout for `tracks`: `tfhd` sample defaults where every
    /// sample of a track agrees, `first_sample_flags` when only the first
    /// differs, and no per-sample field those make redundant.
    ///
    /// This is a caller's policy, not a default: a writer that is handed no
    /// layout keeps its canonical per-sample form.
    pub fn compact(tracks: &[crate::writer::FragmentTrack<'_>]) -> Result<Self> {
        let mut laid_out = Vec::with_capacity(tracks.len());
        for track in tracks {
            laid_out.push(TrackFragmentLayout::compact(track)?);
        }
        Ok(Self {
            sequence_number: 0,
            tracks: laid_out,
            children: Vec::new(),
            media: MediaPlacement::AfterMoof,
            before: Vec::new(),
            between: Vec::new(),
        })
    }
}

/// The width of each variable-width `tfra` field, as the wire states it: the
/// byte count **minus one** (§8.8.10.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct TfraLengthSizes {
    /// `length_size_of_traf_num`.
    pub traf: u8,
    /// `length_size_of_trun_num`.
    pub trun: u8,
    /// `length_size_of_sample_num`.
    pub sample: u8,
}

/// One track's `tfra` entry in a recorded `mfra`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct MfraTrackForm {
    /// `tfra.track_ID`.
    pub track_id: TrackId,
    /// The `tfra` version (§8.8.10.2): 0 makes `time`/`moof_offset` 32-bit.
    pub version: u8,
    /// The variable-field widths.
    pub lengths: TfraLengthSizes,
    /// Which samples the `tfra` lists.
    pub entries: TfraEntries,
    /// The `traf_number` the source states in every entry, when it is one
    /// number whatever the position of the `traf` in its `moof`; `None` numbers
    /// each entry by the position the standard gives.
    pub traf_number: Option<u32>,
}

/// Which samples of a fragment a `tfra` lists (§8.8.10).
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub enum TfraEntries {
    /// The first sync sample of each fragment that has one.
    #[default]
    FirstSync,
    /// Every sync sample of a fragment (several entries share one
    /// `moof_offset`).
    EverySync,
    /// The first sample of every fragment, sync or not.
    FragmentStart,
}

impl TfraEntries {
    /// The choice's stable label.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::FirstSync => "first-sync",
            Self::EverySync => "every-sync",
            Self::FragmentStart => "fragment-start",
        }
    }
}

broadcast_core::impl_spec_display!(TfraEntries);

/// The form of a trailing `mfra`: one [`MfraTrackForm`] per `tfra`, in the
/// source's order.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct MfraForm {
    /// The `tfra`s to emit, in order.
    pub tracks: Vec<MfraTrackForm>,
}

/// One recorded `sidx` reference (§8.14.3). Its size is recomputed from the
/// fragment the writer placed; every other field is the source's value.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct SegmentIndexReference {
    /// `reference_type`: 0 for a media fragment, 1 for a nested index.
    pub reference_type: u8,
    /// `referenced_size` as the source stated it, recomputed when a writer
    /// has no recorded reference.
    pub referenced_size: u32,
    /// `subsegment_duration`, in the index's timescale.
    pub duration: u32,
    /// `starts_with_sap`.
    pub starts_with_sap: u8,
    /// `SAP_type`.
    pub sap_type: u8,
    /// `sap_delta_time`.
    pub sap_delta_time: u32,
}

/// The form of a `sidx` (§8.14.3) over the fragments that follow it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct SegmentIndexForm {
    /// `sidx` version: 0 makes the presentation time and first offset 32-bit.
    pub version: u8,
    /// `sidx` flags.
    pub flags: u32,
    /// `reference_ID`: the track whose timeline the durations are in.
    pub reference_id: TrackId,
    /// `timescale` of that timeline.
    pub timescale: Timescale,
    /// `earliest_presentation_time`.
    pub earliest_presentation_time: u64,
    /// `reference_type`: 0 for a media segment. A nested sub-segment index (1)
    /// is not reproduced.
    pub reference_type: u8,
    /// `SAP_type` (§8.14.3) each reference states for a segment that starts
    /// with a stream access point; 0 states none.
    pub sap_type: u8,
    /// The 16 reserved bits before `reference_count` (§8.14.3.2).
    pub reserved: u16,
    /// `first_offset`: the byte offset of the first fragment from the index's
    /// anchor, recomputed from where the writer places that fragment.
    pub first_offset: u64,
    /// The source's references, in wire order, when they agree with the
    /// fragments this rewrite writes. Empty for a writer-made index.
    pub references: Vec<SegmentIndexReference>,
    /// How many written fragments this index describes.
    pub fragments: usize,
}

impl SegmentIndexForm {
    /// The form an author's `sidx` takes over `reference_id`'s timeline.
    #[must_use]
    pub fn new(reference_id: TrackId, timescale: Timescale) -> Self {
        Self {
            version: 0,
            flags: 0,
            reference_id,
            timescale,
            earliest_presentation_time: 0,
            reference_type: 0,
            sap_type: crate::writer::index::SIDX_SAP_TYPE_CLOSED_GOP,
            reserved: 0,
            first_offset: 0,
            references: Vec::new(),
            fragments: 0,
        }
    }
}

/// The index boxes a fragmented file carries around its fragments: the
/// `sidx` that precedes them and the `mfra` that follows.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct FragmentIndex {
    /// The segment index form, when the file carries a `sidx`.
    pub sidx: Option<SegmentIndexForm>,
    /// The random-access form, when the file ends with an `mfra`.
    pub mfra: Option<MfraForm>,
    /// Boxes the source placed before its segment index (`styp`), in order.
    pub index_prefix: Vec<OpaqueBox>,
    /// Boxes the source placed after its segment index (`prft`), in order.
    pub index_suffix: Vec<OpaqueBox>,
    /// Opaque index boxes to place before each successive fragment, for a
    /// source with one `sidx` per segment. Each inner vector is one segment's
    /// prefix, in wire order.
    pub per_fragment_index: Vec<Vec<OpaqueBox>>,
}

impl TrackFragmentLayout {
    /// The compact layout for one track's samples: defaults in the `tfhd`
    /// wherever every sample agrees, `first_sample_flags` where only the first
    /// sample differs, and a composition offset only when one is non-zero.
    fn compact(track: &crate::writer::FragmentTrack<'_>) -> Result<Self> {
        let samples = track.samples;
        let mut sizes = Vec::with_capacity(samples.len());
        for sample in samples {
            sizes.push(u32::try_from(sample.data.len()).map_err(|_| {
                Error::InvalidInput("sample larger than the 32-bit trun sample_size field")
            })?);
        }
        let duration = uniform(samples.iter().map(|sample| sample.meta.duration));
        let size = uniform(sizes.iter().copied());
        let flags = uniform(samples.iter().map(|sample| sample_flags(sample.meta.sync)));
        // A run that states no per-sample flags takes its first sample's from
        // `first_sample_flags` and every later one from the `tfhd` default, so
        // "only the first differs" is still fully described.
        let first_flags = samples.first().map(|sample| sample_flags(sample.meta.sync));
        let later_flags = uniform(samples.iter().skip(1).map(|s| sample_flags(s.meta.sync)));
        let any_offset = samples
            .iter()
            .any(|sample| sample.meta.composition_offset != 0);
        let negative_offset = samples
            .iter()
            .any(|sample| sample.meta.composition_offset < 0);

        let mut tfhd = TrackFragmentHeaderLayout {
            flags: crate::movie_fragment::TFHD_DEFAULT_BASE_IS_MOOF,
            sample_description_index: uniform(
                samples.iter().map(|sample| sample.meta.description_index),
            )
            .filter(|index| *index != track.trex.sample_description_index),
            ..TrackFragmentHeaderLayout::default()
        };
        let mut fields = RunFields::default();
        match duration {
            Some(value) => tfhd.default_sample_duration = Some(value),
            None => fields.duration = true,
        }
        match size {
            Some(value) => tfhd.default_sample_size = Some(value),
            None => fields.size = true,
        }
        let mut first_sample_flags = None;
        match flags {
            Some(value) => tfhd.default_sample_flags = Some(value),
            None => match (first_flags, later_flags) {
                (Some(first), Some(later)) if first != later => {
                    tfhd.default_sample_flags = Some(later);
                    first_sample_flags = Some(first);
                }
                _ => fields.flags = true,
            },
        }
        fields.composition_offset = any_offset;
        Ok(Self {
            track_id: track.track_id,
            tfhd,
            tfdt_version: 1,
            base_decode_time: Some(track.base_decode_time),
            runs: alloc::vec![RunLayout {
                version: if negative_offset { 1 } else { 0 },
                fields,
                data_offset: true,
                first_sample_flags,
                sample_flags: Vec::new(),
                sample_count: samples.len(),
                trailing: Vec::new(),
            }],
            children: Vec::new(),
        })
    }
}

/// The single value every entry of `values` has, or `None` when they differ
/// or there are none.
fn uniform<T: PartialEq + Copy>(mut values: impl Iterator<Item = T>) -> Option<T> {
    let first = values.next()?;
    values.all(|value| value == first).then_some(first)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The layout record is plain data, so a reader's fragment step stays
    /// usable across threads.
    #[test]
    fn every_layout_type_is_send_and_sync() {
        fn assert_sync<T: Send + Sync>() {}
        assert_sync::<RunFields>();
        assert_sync::<RunLayout>();
        assert_sync::<TrackFragmentHeaderLayout>();
        assert_sync::<TrackFragmentLayout>();
        assert_sync::<FragmentLayout>();
        assert_sync::<TfraLengthSizes>();
        assert_sync::<MfraTrackForm>();
        assert_sync::<MfraForm>();
        assert_sync::<SegmentIndexForm>();
        assert_sync::<FragmentIndex>();
    }

    /// The `tr_flags` round trip: the bits a record carries are exactly the
    /// bits the parsed word states.
    #[test]
    fn run_fields_round_trip_their_flags() {
        let all = RunFields {
            duration: true,
            size: true,
            flags: true,
            composition_offset: true,
        };
        assert_eq!(RunFields::from_flags(all.flags()), all);
        let none = RunFields::default();
        assert_eq!(none.flags(), 0);
        assert_eq!(RunFields::from_flags(0), none);
    }

    /// A `tfhd` that states an absolute base is recorded against its `moof`,
    /// so the same fragment at another offset still describes itself.
    #[test]
    fn a_base_data_offset_is_recorded_relative_to_its_moof() {
        let tfhd = TrackFragmentHeaderBox::new(
            0,
            TrackId::new(1),
            Some(5_000),
            None,
            Some(40),
            None,
            None,
        );
        let layout = TrackFragmentHeaderLayout::from_tfhd(&tfhd, 5_000).expect("recorded");
        assert_eq!(layout.base_data_offset, Some(0));
        // The composition of the two is the absolute base again.
        assert_eq!(layout.default_sample_duration, Some(40));
        assert_eq!(
            layout.flags, 0,
            "presence lives in the options, not in the flags"
        );
        let elsewhere = TrackFragmentHeaderLayout::from_tfhd(&tfhd, 4_000).expect("recorded");
        assert_eq!(elsewhere.base_data_offset, Some(1_000));
    }

    /// A fragment whose `mdat` ends early states more samples than the input
    /// holds; the layout is cut to what was delivered, in `traf` order.
    #[test]
    fn a_layout_is_cut_to_the_samples_that_were_delivered() {
        let run = |count: usize| RunLayout {
            version: 0,
            fields: RunFields::default(),
            data_offset: true,
            first_sample_flags: None,
            sample_flags: vec![1; count],
            sample_count: count,
            trailing: Vec::new(),
        };
        let track = |id: u32, runs: Vec<RunLayout>| TrackFragmentLayout {
            track_id: TrackId::new(id),
            tfhd: TrackFragmentHeaderLayout::default(),
            tfdt_version: 1,
            base_decode_time: None,
            children: (0..runs.len()).map(TrafChild::Trun).collect(),
            runs,
        };
        let layout = FragmentLayout {
            sequence_number: 1,
            tracks: vec![track(1, vec![run(4), run(3)]), track(2, vec![run(2)])],
            children: vec![MoofChild::Traf(0), MoofChild::Traf(1)],
            media: MediaPlacement::AfterMoof,
            before: Vec::new(),
            between: Vec::new(),
        };
        let cut = layout.truncated_to(&[(TrackId::new(1), 5)]);
        let counts: Vec<Vec<usize>> = cut
            .tracks
            .iter()
            .map(|track| track.runs.iter().map(|run| run.sample_count).collect())
            .collect();
        assert_eq!(counts, vec![vec![4, 1], vec![0]]);
        assert_eq!(cut.tracks[0].runs[1].sample_flags.len(), 1);
        assert_eq!(cut.tracks[0].children.len(), 2, "every run stays listed");
    }

    #[test]
    fn a_shared_layout_is_cut_without_dropping_the_truncation() {
        let run = RunLayout {
            version: 0,
            fields: RunFields::default(),
            data_offset: true,
            first_sample_flags: None,
            sample_flags: vec![1; 4],
            sample_count: 4,
            trailing: Vec::new(),
        };
        let track = TrackFragmentLayout {
            track_id: TrackId::new(1),
            tfhd: TrackFragmentHeaderLayout::default(),
            tfdt_version: 1,
            base_decode_time: None,
            children: vec![TrafChild::Trun(0)],
            runs: vec![run],
        };
        let mut layout = Arc::new(FragmentLayout {
            sequence_number: 1,
            tracks: vec![track],
            children: vec![MoofChild::Traf(0)],
            media: MediaPlacement::AfterMoof,
            before: Vec::new(),
            between: Vec::new(),
        });
        let alias = Arc::clone(&layout);
        FragmentLayout::truncate_shared(&mut layout, &[(TrackId::new(1), 2)]);
        assert_eq!(layout.tracks[0].runs[0].sample_count, 2);
        assert_eq!(alias.tracks[0].runs[0].sample_count, 4);
    }
}
