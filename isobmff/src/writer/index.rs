//! The `sidx` and `mfra` a fragmented writer regenerates from what it wrote.
//!
//! ISO/IEC 14496-12:2026 §8.14.3 (segment index) and §8.8.9-§8.8.11 (random
//! access): one `sidx` reference per written fragment and one `tfra` entry per
//! fragment a track appears in (`private/specs-verified/mpeg/isobmff/sidx.md`,
//! `private/specs-verified/mpeg/isobmff/fragment-boxes.md`).
//!
//! Both boxes address the file by byte offset, so a carried copy would state
//! the *source's* positions. They are rebuilt from the offsets this writer
//! placed its own fragments at, in the form the source used (version,
//! reference type, `tfra` field widths). Nothing but the offsets and per-track
//! durations is kept: no sample bytes, and no second copy of the media.

use crate::error::{Error, Result};
use crate::frag_layout::{FragmentIndex, MfraTrackForm, SegmentIndexForm};
use crate::timing::{
    MovieFragmentRandomAccessBox, MovieFragmentRandomAccessOffsetBox, SegmentIndexBox,
    SidxReference, TrackFragmentRandomAccessBox, TrackFragmentRandomAccessEntry,
};
use alloc::vec::Vec;
use broadcast_core::Serialize;
use broadcast_core::ids::TrackId;
use broadcast_core::timescale::Timescale;

/// The `sap_type` of a subsegment that starts with a closed GOP: every sample
/// of a written fragment is independently decodable from its first sync sample
/// (§8.14.3).
pub(crate) const SIDX_SAP_TYPE_CLOSED_GOP: u8 = 1;
/// The `mfro`: 8 header bytes, 4 version/flags bytes and the 32-bit size.
const MFRO_LEN: usize = 16;

/// One track's contribution to a written fragment.
#[derive(Debug, Clone)]
pub(crate) struct WrittenTrack {
    /// `tfhd.track_ID`.
    pub track_id: TrackId,
    /// The track's `mdhd.timescale`, which its durations are in.
    pub timescale: Timescale,
    /// One-based position of the `traf` inside its `moof`.
    pub traf_number: u32,
    /// Sum of the track's sample durations in this fragment.
    pub duration: u64,
    /// The fragment's first sample is a sync sample.
    pub starts_with_sync: bool,
    /// The sync samples a `tfra` lists: the first only, or every one when the
    /// recorded form lists them all. Each is its one-based `trun` number, its
    /// one-based position inside that run and its presentation time.
    pub syncs: Vec<(u32, u32, u64)>,
}

/// One fragment the writer emitted, by the offsets it landed at.
#[derive(Debug, Clone)]
pub(crate) struct WrittenFragment {
    /// Absolute offset of the fragment's `moof`.
    pub moof_offset: u64,
    /// Absolute offset one past the fragment's media.
    pub end: u64,
    /// Every track the fragment carries, in `traf` order.
    pub tracks: Vec<WrittenTrack>,
}

impl WrittenFragment {
    fn track(&self, track_id: TrackId) -> Option<&WrittenTrack> {
        self.tracks.iter().find(|track| track.track_id == track_id)
    }
}

/// The `sidx` over `written` in `form`'s form, or `None` when the writer was
/// not asked for one.
pub(crate) fn segment_index(
    form: Option<&SegmentIndexForm>,
    written: &[WrittenFragment],
    carried_bytes: u64,
) -> Result<Option<Vec<u8>>> {
    let Some(form) = form else {
        return Ok(None);
    };
    if form.reference_type != 0 {
        return Err(Error::UnsupportedFeature(
            "a segment index of nested sub-segment indexes is not regenerated",
        ));
    }
    let mut generated = Vec::with_capacity(written.len());
    for (index, fragment) in written.iter().enumerate() {
        let end = match written.get(index.saturating_add(1)) {
            Some(next) => next.moof_offset,
            None => fragment.end,
        };
        let mut referenced_size = end.saturating_sub(fragment.moof_offset);
        if index == 0 {
            referenced_size = referenced_size.saturating_add(carried_bytes);
        }
        let track = fragment.track(form.reference_id);
        generated.push(SidxReference {
            reference_type: form.reference_type,
            referenced_size: u32::try_from(referenced_size).map_err(|_| {
                Error::InvalidInput("a fragment is larger than a sidx referenced_size can state")
            })?,
            subsegment_duration: match track {
                Some(track) => scaled_duration(track.duration, track.timescale, form.timescale)?,
                None => 0,
            },
            starts_with_sap: u8::from(track.is_some_and(|track| track.starts_with_sync)),
            sap_type: form.sap_type,
            sap_delta_time: 0,
        });
    }
    let recorded = form.references.len() == generated.len()
        && form
            .references
            .iter()
            .zip(&generated)
            .all(|(source, made)| {
                source.reference_type == made.reference_type
                    && source.referenced_size == made.referenced_size
                    && source.duration == made.subsegment_duration
            });
    let references: Vec<SidxReference> = if recorded {
        form.references
            .iter()
            .map(|source| SidxReference {
                reference_type: source.reference_type,
                referenced_size: source.referenced_size,
                subsegment_duration: source.duration,
                starts_with_sap: source.starts_with_sap,
                sap_type: source.sap_type,
                sap_delta_time: source.sap_delta_time,
            })
            .collect()
    } else {
        generated
    };
    let mut boxed = SegmentIndexBox::new(
        form.version,
        form.flags,
        form.reference_id.value(),
        form.timescale,
        form.earliest_presentation_time,
        if recorded { form.first_offset } else { 0 },
        references,
    );
    if recorded {
        boxed.reserved = form.reserved;
    }
    Ok(Some(boxed.try_to_bytes()?))
}

/// `duration` converted from `from` to `to` ticks per second.
fn scaled_duration(duration: u64, from: Timescale, to: Timescale) -> Result<u32> {
    let scaled = u128::from(duration) * u128::from(to.get());
    let ticks = scaled / u128::from(from.get().max(1));
    u32::try_from(ticks).map_err(|_| {
        Error::InvalidInput("a fragment is longer than a sidx subsegment_duration can state")
    })
}

/// The trailing `mfra` over `written` in `form`'s form, or `None` when the
/// writer was not asked for one.
pub(crate) fn random_access(
    form: Option<&crate::frag_layout::MfraForm>,
    written: &[WrittenFragment],
) -> Result<Option<Vec<u8>>> {
    let Some(form) = form else {
        return Ok(None);
    };
    let mut tables = Vec::with_capacity(form.tracks.len());
    for track in &form.tracks {
        let entries: Vec<TrackFragmentRandomAccessEntry> = written
            .iter()
            .filter_map(|fragment| {
                let carried = fragment.track(track.track_id)?;
                Some(
                    carried
                        .syncs
                        .iter()
                        .map(|&(trun_number, sample_number, time)| {
                            TrackFragmentRandomAccessEntry {
                                time,
                                moof_offset: fragment.moof_offset,
                                traf_number: track.traf_number.unwrap_or(carried.traf_number),
                                trun_number,
                                sample_number,
                            }
                        }),
                )
            })
            .flatten()
            .collect();
        if entries.is_empty() {
            continue;
        }
        tables.push(tfra(track, entries));
    }
    let size = tables
        .iter()
        .try_fold(
            crate::box_types::BOX_HEADER_MIN_SIZE + MFRO_LEN,
            |total, table| total.checked_add(table.serialized_len()),
        )
        .ok_or(Error::InvalidInput("mfra length overflows"))?;
    let parent_size = broadcast_core::len::fit_u32(size, "mfro parent_size")?;
    let mfra = MovieFragmentRandomAccessBox {
        tfra: tables,
        mfro: MovieFragmentRandomAccessOffsetBox {
            version: 0,
            flags: 0,
            parent_size,
        },
    };
    Ok(Some(mfra.try_to_bytes()?))
}

/// One track's `tfra` in the recorded form.
fn tfra(
    track: &MfraTrackForm,
    entries: Vec<TrackFragmentRandomAccessEntry>,
) -> TrackFragmentRandomAccessBox {
    let wide = entries
        .iter()
        .any(|entry| entry.time > u64::from(u32::MAX) || entry.moof_offset > u64::from(u32::MAX));
    TrackFragmentRandomAccessBox::new(
        if wide {
            track.version.max(1)
        } else {
            track.version
        },
        0,
        track.track_id,
        track.lengths.traf,
        track.lengths.trun,
        track.lengths.sample,
        entries,
    )
}

/// The `sidx` bytes over `written`, when the index layout sets a form.
pub(crate) fn sidx_bytes(
    index: &FragmentIndex,
    written: &[WrittenFragment],
) -> Result<Option<Vec<u8>>> {
    if !index.per_fragment_index.is_empty() {
        return Ok(None);
    }
    let mut carried = 0u64;
    for boxed in &index.index_suffix {
        let bytes = boxed.clone().try_to_bytes()?;
        carried = carried.saturating_add(bytes.len() as u64);
    }
    let segment = segment_index(index.sidx.as_ref(), written, carried)?;
    if segment.is_none() && index.index_prefix.is_empty() && index.index_suffix.is_empty() {
        return Ok(None);
    }
    let mut out = Vec::new();
    for boxed in &index.index_prefix {
        out.extend_from_slice(&boxed.clone().try_to_bytes()?);
    }
    if let Some(segment) = segment {
        out.extend_from_slice(&segment);
    }
    for boxed in &index.index_suffix {
        out.extend_from_slice(&boxed.clone().try_to_bytes()?);
    }
    Ok(Some(out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use broadcast_core::Parse;
    use broadcast_core::ids::TrackId;

    fn entry(time: u64, moof_offset: u64) -> TrackFragmentRandomAccessEntry {
        TrackFragmentRandomAccessEntry {
            time,
            moof_offset,
            traf_number: 1,
            trun_number: 1,
            sample_number: 1,
        }
    }

    #[test]
    fn a_source_styp_and_prft_are_emitted_around_the_generated_sidx() {
        let styp = crate::box_support::OpaqueBox::new(*b"styp", vec![0, 0, 0, 0]);
        let prft = crate::box_support::OpaqueBox::new(*b"prft", vec![1, 2, 3, 4]);
        let index = FragmentIndex {
            sidx: Some(SegmentIndexForm::new(
                TrackId::new(1),
                Timescale::new(1000).expect("timescale"),
            )),
            index_prefix: vec![styp.clone()],
            index_suffix: vec![prft.clone()],
            ..FragmentIndex::default()
        };
        let bytes = sidx_bytes(
            &index,
            &[WrittenFragment {
                moof_offset: 64,
                end: 128,
                tracks: vec![WrittenTrack {
                    track_id: TrackId::new(1),
                    timescale: Timescale::new(1000).expect("timescale"),
                    traf_number: 1,
                    duration: 1000,
                    starts_with_sync: true,
                    syncs: vec![(1, 1, 0)],
                }],
            }],
        )
        .expect("writes")
        .expect("an index");
        assert!(
            bytes.starts_with(&styp.clone().try_to_bytes().expect("styp")),
            "the styp precedes the index"
        );
        assert!(
            bytes.ends_with(&prft.clone().try_to_bytes().expect("prft")),
            "the prft follows the index"
        );
    }

    #[test]
    fn a_recorded_sidx_keeps_the_source_duration_and_first_offset() {
        let mut form =
            SegmentIndexForm::new(TrackId::new(1), Timescale::new(1000).expect("timescale"));
        form.first_offset = 7;
        form.reserved = 3;
        form.references
            .push(crate::frag_layout::SegmentIndexReference {
                reference_type: 0,
                referenced_size: 64,
                duration: 1000,
                starts_with_sap: 1,
                sap_type: 2,
                sap_delta_time: 9,
            });
        let bytes = segment_index(
            Some(&form),
            &[WrittenFragment {
                moof_offset: 64,
                end: 128,
                tracks: vec![WrittenTrack {
                    track_id: TrackId::new(1),
                    timescale: Timescale::new(1000).expect("timescale"),
                    traf_number: 1,
                    duration: 1000,
                    starts_with_sync: false,
                    syncs: Vec::new(),
                }],
            }],
            0,
        )
        .expect("writes")
        .expect("an index");
        let parsed = SegmentIndexBox::parse(&bytes).expect("parses");
        assert_eq!(parsed.first_offset, 7, "the first offset is the source's");
        assert_eq!(parsed.reserved, 3, "the reserved bits are the source's");
        assert_eq!(parsed.references.len(), 1, "one recorded reference");
        assert_eq!(parsed.references[0].subsegment_duration, 1000);
        assert_eq!(parsed.references[0].starts_with_sap, 1);
        assert_eq!(parsed.references[0].sap_type, 2);
        assert_eq!(parsed.references[0].sap_delta_time, 9);
        assert_eq!(parsed.references[0].referenced_size, 64);
    }

    #[test]
    fn a_recorded_32_bit_tfra_widens_when_a_time_or_offset_needs_it() {
        let form = MfraTrackForm {
            track_id: TrackId::new(1),
            version: 0,
            lengths: crate::frag_layout::TfraLengthSizes::default(),
            entries: crate::frag_layout::TfraEntries::FirstSync,
            traf_number: None,
        };
        assert_eq!(tfra(&form, vec![entry(5, 6)]).version, 0);
        assert_eq!(
            tfra(&form, vec![entry(u64::from(u32::MAX) + 1, 6)]).version,
            1
        );
        assert_eq!(
            tfra(&form, vec![entry(5, u64::from(u32::MAX) + 1)]).version,
            1
        );
        let bytes = tfra(&form, vec![entry(1 << 50, 6)])
            .try_to_bytes()
            .expect("writes");
        assert!(!bytes.is_empty());
    }
}
