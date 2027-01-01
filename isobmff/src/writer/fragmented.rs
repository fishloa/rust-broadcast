//! The fragmented writer's buffers and the one `moof`+`mdat` builder.
//!
//! ISO/IEC 14496-12:2026 §8.8 (movie fragments): `mfhd`, `traf`, `tfhd`,
//! `tfdt`, `trun` and the `mdat` each `trun.data_offset` resolves against
//! under `default-base-is-moof`. The CENC `senc`/`saiz`/`saio` emission is
//! Common Encryption (de facto)

use super::index::{WrittenFragment, WrittenTrack};
use super::{
    EmptyTrack, Fragment, FragmentOptions, FragmentTrack, SampleData, SampleMeta, SegmentBrands,
    TREX_DEFAULT_DESCRIPTION_INDEX, TrackFragment, TrackSetup, TrexDefaults,
};
use crate::box_types::{BOX_HEADER_MIN_SIZE, BOX_TYPE_SIZE, LARGESIZE_SIZE};
use crate::cenc::{
    MultiKeySampleInfo, SAIO, SAIZ, SENC, SampleEncryptionEntry, SampleEncryptionGroupEntry,
};
use crate::emsg::EmsgBox;
use crate::error::{Error, Result};
use crate::frag_layout::{
    FragmentIndex, FragmentLayout, MediaPlacement, MfraForm, MfraTrackForm, SegmentIndexForm,
    TfraEntries, TfraLengthSizes, sample_flags,
};
use crate::limits::Limits;
use crate::movie_fragment::{
    CENC_AUX_INFO_TYPES, MoofChild, MovieFragmentBox, MovieFragmentHeaderBox,
    SAIZ_SUBSAMPLE_COUNT_SIZE, SAIZ_SUBSAMPLE_ENTRY_SIZE, SAMPLE_FLAG_IS_NON_SYNC,
    SAMPLE_FLAGS_NON_SYNC, SAMPLE_FLAGS_SYNC, SENC_ENTRIES_OFFSET, TFHD_DEFAULT_BASE_IS_MOOF,
    TFHD_DEFAULT_SAMPLE_DURATION_PRESENT, TFHD_DURATION_IS_EMPTY, TRUN_DATA_OFFSET_PRESENT,
    TRUN_SAMPLE_COMPOSITION_TIME_OFFSET_PRESENT, TRUN_SAMPLE_DURATION_PRESENT,
    TRUN_SAMPLE_FLAGS_PRESENT, TRUN_SAMPLE_SIZE_PRESENT, TrackFragmentBaseMediaDecodeTimeBox,
    TrackFragmentBox, TrackFragmentHeaderBox, TrackFragmentRunBox, TrafChild, TrunSample,
    aux_info_type_of, aux_info_type_parameter_of,
};
use crate::segments::{MOOF, SegmentTypeBox};
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use broadcast_core::Serialize;
use broadcast_core::ids::TrackId;
use broadcast_core::timescale::Timescale;

/// The per-sample overhead a buffered fragment reserves for its `trun` record
/// and bookkeeping, so the fragment cap bounds the whole buffer rather than
/// only the coded bytes.
const SAMPLE_RECORD_BYTES: u64 = core::mem::size_of::<TrunSample>() as u64;

/// One buffered sample: its metadata and its coded bytes.
struct BufferedSample {
    meta: SampleMeta,
    data: Vec<u8>,
}

/// One track's buffer between two flushes.
struct TrackState {
    setup: TrackSetup,
    base_decode_time: u64,
    active: bool,
    samples: Vec<BufferedSample>,
}

impl TrackState {
    fn new(setup: TrackSetup) -> Self {
        Self {
            setup,
            base_decode_time: 0,
            active: false,
            samples: Vec::new(),
        }
    }
}

/// The sans-IO fragmented writer returned by
/// [`Writer::fragmented`](super::Writer::fragmented).
pub struct FragmentedWriter {
    tracks: Vec<TrackState>,
    movie_timescale: Timescale,
    limits: Limits,
    file_type: super::FileType,
    shell: Option<crate::plan::MovieShell>,
    sequence_number: u32,
    buffered_bytes: u64,
    layout: Option<FragmentLayout>,
    compact: bool,
    position: u64,
    index: FragmentIndex,
    written: Vec<WrittenFragment>,
    mfra_window: usize,
    sidx_window: usize,
    unindexed: u64,
    fragment_count: usize,
}

impl FragmentedWriter {
    pub(crate) fn new(
        tracks: Vec<TrackSetup>,
        movie_timescale: Timescale,
        limits: Limits,
    ) -> Result<Self> {
        let mut seen = Vec::with_capacity(tracks.len());
        for track in &tracks {
            if seen.contains(&track.track_id) {
                return Err(Error::InvalidInput(
                    "duplicate track id in a fragmented writer",
                ));
            }
            seen.push(track.track_id);
        }
        Ok(Self {
            tracks: tracks.into_iter().map(TrackState::new).collect(),
            movie_timescale,
            limits,
            file_type: super::FileType::fragmented(),
            shell: None,
            sequence_number: 1,
            buffered_bytes: 0,
            layout: None,
            compact: false,
            position: 0,
            index: FragmentIndex::default(),
            written: Vec::new(),
            mfra_window: 0,
            sidx_window: 0,
            unindexed: 0,
            fragment_count: 0,
        })
    }

    /// Replace the `ftyp` brand set of [`FragmentedWriter::init`].
    pub fn set_file_type(&mut self, file_type: super::FileType) {
        self.file_type = file_type;
    }

    /// Attach the source movie shell, so [`FragmentedWriter::init`] reproduces
    /// the `moov` children a [`TrackSetup`] does not model.
    ///
    /// A track whose setup states no `trex` defaults takes the shell's `mvex`
    /// ones, so a layout that leaves a field to the movie defaults is checked
    /// against what the source declared.
    pub fn set_movie_shell(&mut self, shell: crate::plan::MovieShell) {
        if let Some(mvex) = &shell.mvex {
            for track in &mut self.tracks {
                if track.setup.trex.is_none()
                    && let Some(trex) = mvex
                        .trex
                        .iter()
                        .find(|trex| trex.track_id == track.setup.track_id)
                {
                    track.setup.trex = Some(TrexDefaults {
                        sample_description_index: trex.default_sample_description_index,
                        default_sample_duration: trex.default_sample_duration,
                        default_sample_size: trex.default_sample_size,
                        default_sample_flags: trex.default_sample_flags,
                    });
                }
            }
        }
        self.shell = Some(shell);
    }

    /// The attached source movie shell, when one was set.
    #[must_use]
    pub fn movie_shell(&self) -> Option<&crate::plan::MovieShell> {
        self.shell.as_ref()
    }

    /// Set the `mfhd.sequence_number` the next flush writes.
    pub fn set_sequence_number(&mut self, sequence_number: u32) {
        self.sequence_number = sequence_number;
    }

    /// The fragmented initialization segment (`ftyp` + `moov`).
    pub fn init(&self) -> Result<Vec<u8>> {
        let setups: Vec<TrackSetup> = self.tracks.iter().map(|t| t.setup.clone()).collect();
        super::build_init_segment(
            &setups,
            self.movie_timescale,
            &self.file_type,
            self.shell.as_ref(),
        )
    }

    /// The trailing boxes the shell carries after the last fragment's media
    /// (`free`, `skip`, a `uuid` box), then the regenerated `mfra` when the
    /// index layout asks for one.
    pub fn trailer(&self) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        let mfra = crate::writer::index::random_access(self.index.mfra.as_ref(), &self.written)?;
        if let Some(shell) = &self.shell {
            for bytes in
                shell.top_level_bytes(crate::plan::BoxPosition::AfterMdat, mfra.is_none())?
            {
                out.extend_from_slice(&bytes);
            }
        }
        if let Some(mfra) = mfra {
            out.extend_from_slice(&mfra);
        }
        Ok(out)
    }

    /// Reproduce `layout` on the next flush, and only that flush.
    ///
    /// Every `tfhd`/`trun` field choice, run split and child order the layout
    /// states is written as it states it; a sample value the layout leaves to
    /// a default is checked against that default and fails with
    /// [`Error::LayoutMismatch`] when it disagrees.
    pub fn set_fragment_layout(&mut self, layout: FragmentLayout) {
        self.layout = Some(layout);
        self.compact = false;
    }

    /// Write every following flush in [`FragmentLayout::compact`]'s form:
    /// `tfhd` sample defaults where the track's samples agree and
    /// `first_sample_flags` where only the first differs. Off by default, so a
    /// writer that is not asked writes this crate's canonical per-sample form.
    pub fn set_compact_layout(&mut self, compact: bool) {
        self.compact = compact;
    }

    /// State the absolute file offset at which the next flush's bytes will be
    /// placed, so a layout's `base_data_offset` and the regenerated
    /// `tfra`/`sidx` entries state real positions. Every flush advances it by
    /// the bytes it returns.
    pub fn set_position(&mut self, position: u64) {
        self.position = position;
    }

    /// The absolute file offset the next flush's bytes will be placed at.
    #[must_use]
    pub fn position(&self) -> u64 {
        self.position
    }

    /// Regenerate the index boxes around the fragments from `index`'s forms,
    /// built over the most recent `window` flushed fragments (see
    /// [`FragmentedWriter::with_mfra`] for what the window means).
    pub fn set_index_layout(&mut self, index: FragmentIndex, window: usize) {
        self.index = index;
        self.mfra_window = window;
        self.sidx_window = window;
        self.trim_written();
    }

    /// The index layout this writer regenerates.
    #[must_use]
    pub fn index_layout(&self) -> &FragmentIndex {
        &self.index
    }

    /// How many flushed fragments the index no longer describes, because they
    /// fell outside the index window or were
    /// flushed before an index form was set.
    #[must_use]
    pub fn unindexed_fragments(&self) -> u64 {
        self.unindexed
    }

    /// How many fragment records the writer holds for its index.
    #[must_use]
    pub fn indexed_fragments(&self) -> usize {
        self.written.len()
    }

    fn index_window(&self) -> usize {
        let mfra = if self.index.mfra.is_some() {
            self.mfra_window
        } else {
            0
        };
        let sidx = if self.index.sidx.is_some() {
            self.sidx_window
        } else {
            0
        };
        mfra.max(sidx)
    }

    fn record_written(&mut self, written: WrittenFragment) {
        self.written.push(written);
        self.trim_written();
    }

    fn trim_written(&mut self) {
        let window = self.index_window();
        if self.written.len() > window {
            let excess = self.written.len() - window;
            self.written.drain(..excess);
            self.unindexed = self
                .unindexed
                .saturating_add(u64::try_from(excess).unwrap_or(u64::MAX));
        }
    }

    /// Emit a trailing `mfra` over the `window` most recent flushed
    /// fragments (`None` emits none), in one `tfra` per track with one-byte
    /// variable fields and 64-bit times.
    ///
    /// The writer keeps one small record per fragment of the window and no
    /// more, so its memory is bounded by the caller's `window`; when more
    /// fragments have been flushed the oldest fall out of the index, which
    /// then describes the window, not the whole stream, and are counted in
    /// [`FragmentedWriter::unindexed_fragments`]. A whole-file index passes
    /// the file's fragment count. With no index form requested nothing is
    /// kept.
    pub fn with_mfra(&mut self, window: Option<usize>) -> &mut Self {
        self.mfra_window = window.unwrap_or(0);
        self.index.mfra = window.map(|_| {
            let tracks = self
                .tracks
                .iter()
                .map(|track| MfraTrackForm {
                    track_id: track.setup.track_id,
                    version: 1,
                    lengths: TfraLengthSizes::default(),
                    entries: TfraEntries::FirstSync,
                    traf_number: None,
                })
                .collect();
            MfraForm { tracks }
        });
        self.trim_written();
        self
    }

    /// Emit a leading segment index over the `window` most recent flushed
    /// fragments (`None` emits none), on the first track's timeline; the
    /// window bounds the writer's memory as for
    /// [`FragmentedWriter::with_mfra`].
    pub fn with_sidx(&mut self, window: Option<usize>) -> &mut Self {
        self.sidx_window = window.unwrap_or(0);
        self.index.sidx = if window.is_some() {
            self.tracks
                .first()
                .map(|track| SegmentIndexForm::new(track.setup.track_id, track.setup.timescale))
        } else {
            None
        };
        self.trim_written();
        self
    }

    /// The segment index over the flushed fragments, for a caller to place
    /// before the first of them (streaming output cannot insert it once the
    /// fragments are gone).
    pub fn segment_index(&self) -> Result<Option<Vec<u8>>> {
        crate::writer::index::sidx_bytes(&self.index, &self.written)
    }
}

impl FragmentedWriter {
    /// Anchor a track's fragment at an absolute decode time (`tfdt`, §8.8.12).
    ///
    /// Also marks the track as present in the next flush, so a track with no
    /// samples still gets its (empty) `traf`, matching the caller's track set.
    pub fn set_base_decode_time(&mut self, track: TrackId, decode_time: u64) -> Result<()> {
        let state = self.track_mut(track)?;
        state.base_decode_time = decode_time;
        state.active = true;
        Ok(())
    }

    /// Buffer one sample for the next fragment.
    ///
    /// Fails with [`Error::FragmentTooLarge`] before the buffer grows past
    /// [`Limits::max_fragment_bytes`].
    pub fn push(&mut self, track: TrackId, meta: SampleMeta, data: &[u8]) -> Result<()> {
        let limit = self.limits.max_fragment_bytes;
        let data_len = u64::try_from(data.len()).map_err(|_| Error::FragmentTooLarge { limit })?;
        let aux_len = meta.aux.as_ref().map_or(0u64, |aux| {
            (aux.initialization_vector.len()
                + aux.subsamples.len() * core::mem::size_of::<crate::cenc::SubSampleEntry>())
                as u64
        });
        let add = data_len
            .checked_add(aux_len)
            .and_then(|n| n.checked_add(SAMPLE_RECORD_BYTES))
            .ok_or(Error::FragmentTooLarge { limit })?;
        let projected = self
            .buffered_bytes
            .checked_add(add)
            .ok_or(Error::FragmentTooLarge { limit })?;
        if projected > limit {
            return Err(Error::FragmentTooLarge { limit });
        }
        let state = self.track_mut(track)?;
        state.samples.push(BufferedSample {
            meta,
            data: data.to_vec(),
        });
        state.active = true;
        self.buffered_bytes = projected;
        Ok(())
    }

    /// Flush one fragment with no `styp` and no events.
    pub fn flush(&mut self) -> Result<Option<Fragment>> {
        self.flush_with(None, &[])
    }

    /// Flush one `[styp] [emsg]* moof mdat` fragment.
    ///
    /// `None` when no track is active. The buffer is cleared only after the
    /// fragment has been built, so a failed build leaves it intact.
    pub fn flush_with(
        &mut self,
        styp: Option<&SegmentBrands>,
        events: &[EmsgBox<'_>],
    ) -> Result<Option<Fragment>> {
        if !self.tracks.iter().any(|track| track.active) {
            return Ok(None);
        }
        let active: Vec<usize> = (0..self.tracks.len())
            .filter(|&i| {
                self.tracks[i].active
                    || self
                        .layout
                        .as_ref()
                        .is_some_and(|layout| layout.track(self.tracks[i].setup.track_id).is_some())
            })
            .filter(|&i| {
                !self.tracks[i].samples.is_empty()
                    || !self
                        .layout
                        .as_ref()
                        .and_then(|layout| layout.track(self.tracks[i].setup.track_id))
                        .is_some_and(|track| track.runs.iter().any(|run| run.sample_count > 0))
            })
            .collect();
        if active.is_empty() {
            self.layout = None;
            self.compact = false;
            return Ok(None);
        }
        let mut sample_sets: Vec<Vec<SampleData<'_>>> = Vec::with_capacity(active.len());
        let mut anchors: Vec<(TrackId, u64, TrexDefaults)> = Vec::with_capacity(active.len());
        for &i in &active {
            sample_sets.push(
                self.tracks[i]
                    .samples
                    .iter()
                    .map(|s| SampleData {
                        meta: &s.meta,
                        data: &s.data,
                    })
                    .collect(),
            );
            anchors.push((
                self.tracks[i].setup.track_id,
                self.tracks[i].base_decode_time,
                self.tracks[i].setup.trex.unwrap_or_default(),
            ));
        }
        let fragment_tracks: Vec<FragmentTrack<'_>> = anchors
            .iter()
            .enumerate()
            .map(
                |(slot, &(track_id, base_decode_time, trex))| FragmentTrack {
                    track_id,
                    base_decode_time,
                    samples: &sample_sets[slot],
                    trex,
                },
            )
            .collect();
        let declared: Vec<TrackId> = active
            .iter()
            .map(|&i| self.tracks[i].setup.track_id)
            .collect();
        let pending = self
            .layout
            .take()
            .map(|layout| layout.without_undeclared(&declared));
        let compact = self.compact;
        let layout = match pending {
            Some(layout) => Some(layout),
            None if compact => Some(FragmentLayout::compact(&fragment_tracks)?),
            None => None,
        };
        let mut prefix = Vec::new();
        if let Some(boxes) = self.index.per_fragment_index.get(self.fragment_count) {
            for boxed in boxes {
                prefix.extend_from_slice(&boxed.clone().try_to_bytes()?);
            }
        }
        let prefix_len = u64::try_from(prefix.len())
            .map_err(|_| Error::InvalidInput("index prefix is past the 64-bit offset range"))?;
        let start = self
            .position
            .checked_add(prefix_len)
            .ok_or(Error::InvalidInput(
                "fragment start overflows the file offset range",
            ))?;
        let options = FragmentOptions {
            sequence_number: self.sequence_number,
            styp,
            events,
            layout: layout.as_ref(),
            position: start,
        };
        let mut fragment = fragmented_segment(&fragment_tracks, &options)?;
        let written = self.written_fragment(&fragment_tracks, layout.as_ref(), start, &fragment)?;
        self.record_written(written);
        let length = u64::try_from(fragment.bytes.len())
            .map_err(|_| Error::InvalidInput("fragment is past the 64-bit offset range"))?;
        self.position = self
            .position
            .checked_add(prefix_len)
            .and_then(|position| position.checked_add(length))
            .ok_or(Error::InvalidInput(
                "fragment end overflows the file offset range",
            ))?;
        if !prefix.is_empty() {
            prefix.append(&mut fragment.bytes);
            fragment.bytes = prefix;
        }
        self.fragment_count = self.fragment_count.saturating_add(1);
        for state in &mut self.tracks {
            state.samples.clear();
            state.active = false;
        }
        self.buffered_bytes = 0;
        self.sequence_number = self.sequence_number.wrapping_add(1);
        Ok(Some(fragment))
    }

    /// The track order the fragment's `traf`s take: the layout's own when it
    /// states one, else the flush's track order.
    fn traf_order(layout: Option<&FragmentLayout>, tracks: &[FragmentTrack<'_>]) -> Vec<TrackId> {
        let Some(layout) = layout else {
            return tracks.iter().map(|track| track.track_id).collect();
        };
        let mut order = Vec::with_capacity(layout.tracks.len());
        for child in &layout.children {
            if let MoofChild::Traf(index) = child
                && let Some(track) = layout.tracks.get(*index)
            {
                order.push(track.track_id);
            }
        }
        if order.len() != layout.tracks.len() {
            return layout.tracks.iter().map(|track| track.track_id).collect();
        }
        order
    }

    /// The offsets and per-track facts of one emitted fragment.
    fn written_fragment(
        &self,
        tracks: &[FragmentTrack<'_>],
        layout: Option<&FragmentLayout>,
        start: u64,
        fragment: &Fragment,
    ) -> Result<WrittenFragment> {
        let length = u64::try_from(fragment.bytes.len())
            .map_err(|_| Error::InvalidInput("fragment is past the 64-bit offset range"))?;
        let mut written = Vec::with_capacity(layout.map_or(tracks.len(), |l| l.tracks.len()));
        for (slot, track_id) in Self::traf_order(layout, tracks).iter().enumerate() {
            let ft = tracks
                .iter()
                .find(|track| track.track_id == *track_id)
                .ok_or(Error::InvalidInput(
                    "a fragment traf names a track this flush does not carry",
                ))?;
            let timescale = self
                .tracks
                .iter()
                .find(|state| state.setup.track_id == *track_id)
                .ok_or(Error::InvalidInput(
                    "a fragment traf names a track this writer does not hold",
                ))?
                .setup
                .timescale;
            let runs: Vec<usize> = match layout.and_then(|layout| layout.track(*track_id)) {
                Some(track) => track.runs.iter().map(|run| run.sample_count).collect(),
                None => vec![ft.samples.len()],
            };
            let traf_number = u32::try_from(slot.saturating_add(1)).unwrap_or(u32::MAX);
            let entries = self
                .index
                .mfra
                .as_ref()
                .and_then(|mfra| mfra.tracks.iter().find(|form| form.track_id == *track_id))
                .map_or(TfraEntries::FirstSync, |form| form.entries);
            written.push(Self::written_track(
                ft,
                timescale,
                &runs,
                traf_number,
                entries,
            )?);
        }
        let end = start.checked_add(length).ok_or(Error::InvalidInput(
            "fragment end overflows the file offset range",
        ))?;
        Ok(WrittenFragment {
            moof_offset: fragment.moof_offset,
            end,
            tracks: written,
        })
    }

    /// One track's facts for the index boxes: its durations, and where its
    /// first sync sample sits.
    fn written_track(
        ft: &FragmentTrack<'_>,
        timescale: Timescale,
        runs: &[usize],
        traf_number: u32,
        entries: TfraEntries,
    ) -> Result<WrittenTrack> {
        let mut decode_time = ft.base_decode_time;
        let mut duration = 0u64;
        let mut syncs = Vec::new();
        let mut run = 0usize;
        let mut left = runs.first().copied().unwrap_or(0);
        let mut in_run = 0u32;
        for sample in ft.samples {
            if left == 0
                && let Some(next) = runs.get(run.saturating_add(1))
            {
                run = run.saturating_add(1);
                left = *next;
                in_run = 0;
            }
            let listed = match entries {
                TfraEntries::FirstSync => sample.meta.sync && syncs.is_empty(),
                TfraEntries::EverySync => sample.meta.sync,
                TfraEntries::FragmentStart => syncs.is_empty(),
            };
            if listed {
                let time = i128::from(decode_time) + i128::from(sample.meta.composition_offset);
                let sync_time = u64::try_from(time).map_err(|_| Error::TimeOverflow {
                    value: time,
                    what: "sync time",
                })?;
                syncs.push((
                    u32::try_from(run.saturating_add(1)).unwrap_or(u32::MAX),
                    in_run.saturating_add(1),
                    sync_time,
                ));
            }
            let next_duration = duration
                .checked_add(u64::from(sample.meta.duration))
                .ok_or(Error::TimeOverflow {
                    value: i128::from(duration) + i128::from(sample.meta.duration),
                    what: "fragment duration",
                })?;
            let next_decode_time = decode_time
                .checked_add(u64::from(sample.meta.duration))
                .ok_or(Error::TimeOverflow {
                    value: i128::from(decode_time) + i128::from(sample.meta.duration),
                    what: "decode time",
                })?;
            duration = next_duration;
            decode_time = next_decode_time;
            in_run = in_run.saturating_add(1);
            left = left.saturating_sub(1);
        }
        Ok(WrittenTrack {
            track_id: ft.track_id,
            timescale,
            traf_number,
            duration,
            starts_with_sync: ft.samples.first().is_some_and(|sample| sample.meta.sync),
            syncs,
        })
    }

    fn track_mut(&mut self, track: TrackId) -> Result<&mut TrackState> {
        self.tracks
            .iter_mut()
            .find(|t| t.setup.track_id == track)
            .ok_or(Error::InvalidInput(
                "track id is not part of this fragmented writer",
            ))
    }
}

/// Build one `[before]* [styp] [emsg]* moof mdat` fragment over
/// already-collected samples.
///
/// The single fragment builder: [`FragmentedWriter::flush`] prepares its
/// buffers and calls this, and a caller that already holds its samples calls it
/// directly. Without a [`FragmentOptions::layout`] every sample's duration,
/// size, flags and composition offset sits in `trun` and each run is addressed
/// from the `moof` (`default-base-is-moof`, §8.8.7); with one, the `tfhd`/
/// `trun` field choices, the run splits, the child order and the boxes between
/// fragments are the source's, and `trun.data_offset`/`tfhd.base_data_offset`
/// are recomputed from where the fragment is written.
pub fn fragmented_segment(
    tracks: &[FragmentTrack<'_>],
    options: &FragmentOptions<'_>,
) -> Result<Fragment> {
    let parts: Vec<TrackFragment<'_>> =
        tracks.iter().copied().map(TrackFragment::Samples).collect();
    fragmented_segment_parts(&parts, options)
}

/// [`fragmented_segment`] over tracks that may have no sample in this fragment.
///
/// The `traf`s and the media follow the order of `parts`. A track given as
/// [`TrackFragment::Empty`] gets a `traf` with no run and adds nothing to the
/// `mdat`; a fragment of empty tracks only is `moof` and an `mdat` with no
/// payload. Empty tracks write the canonical form, so they refuse a
/// [`FragmentOptions::layout`].
pub fn fragmented_segment_parts(
    parts: &[TrackFragment<'_>],
    options: &FragmentOptions<'_>,
) -> Result<Fragment> {
    if options.layout.is_some()
        && parts
            .iter()
            .any(|part| matches!(part, TrackFragment::Empty(_)))
    {
        return Err(Error::InvalidInput(
            "a recorded fragment layout cannot carry an empty track",
        ));
    }
    let tracks: Vec<FragmentTrack<'_>> = parts
        .iter()
        .map(|part| match part {
            TrackFragment::Samples(track) => *track,
            TrackFragment::Empty(empty) => FragmentTrack {
                track_id: empty.track_id,
                base_decode_time: empty.base_decode_time,
                samples: &[],
                trex: TrexDefaults::default(),
            },
        })
        .collect();
    let tracks = tracks.as_slice();
    let styp = options.styp.map(|brands| SegmentTypeBox {
        major_brand: brands.major_brand,
        minor_version: brands.minor_version,
        compatible_brands: brands.compatible_brands.clone(),
    });

    let mut moof = match options.layout {
        Some(layout) => layout_moof(tracks, layout, options.sequence_number)?,
        None => canonical_moof(parts, options.sequence_number)?,
    };

    let emsg_bytes = event_bytes(options.events)?;
    let mut prefix = Vec::new();
    if let Some(layout) = options.layout {
        for box_ in &layout.before {
            prefix.extend_from_slice(&box_.try_to_bytes()?);
        }
    }
    if let Some(styp) = &styp {
        let mut bytes = vec![0u8; styp.serialized_len()];
        let written = styp.serialize_into(&mut bytes)?;
        bytes.truncate(written);
        prefix.extend_from_slice(&bytes);
    }
    prefix.extend_from_slice(&emsg_bytes);
    let payload_len = mdat_payload_len(&moof, tracks)?;
    let mdat_header_len = mdat_header_len(payload_len)?;
    let media_first = options
        .layout
        .is_some_and(|layout| layout.media == MediaPlacement::BeforeMoof);
    let mut between = Vec::new();
    if let Some(layout) = options.layout.filter(|_| media_first) {
        for box_ in &layout.between {
            between.extend_from_slice(&box_.try_to_bytes()?);
        }
    }
    let leading = if media_first {
        mdat_header_len
            .saturating_add(payload_len)
            .saturating_add(between.len())
    } else {
        0
    };
    let moof_offset = options
        .position
        .checked_add(
            u64::try_from(prefix.len().saturating_add(leading)).map_err(|_| {
                Error::InvalidInput("fragment prefix is past the 64-bit file offset range")
            })?,
        )
        .ok_or(Error::InvalidInput("fragment offset overflows the file"))?;

    let payload_start = if media_first {
        let payload = i64::try_from(payload_len.saturating_add(between.len()))
            .map_err(|_| Error::InvalidInput("fragment media is past the signed 64-bit range"))?;
        payload.checked_neg().ok_or(Error::InvalidInput(
            "fragment media is past the signed 64-bit range",
        ))?
    } else {
        i64::try_from(moof.serialized_len().saturating_add(mdat_header_len))
            .map_err(|_| Error::InvalidInput("fragment offset is past the signed 64-bit range"))?
    };
    place_payload(
        &mut moof,
        tracks,
        moof_offset,
        options.layout,
        payload_start,
    )?;
    let mut moof_bytes = vec![0u8; moof.serialized_len()];
    let written = moof.serialize_into(&mut moof_bytes)?;
    moof_bytes.truncate(written);

    if let Some(layout) = options.layout {
        // A recorded layout carries the source's own protection boxes
        // verbatim; the samples' aux info is not re-derived on top of them,
        // and aux with no carried `senc` to account for it is new.
        for track in tracks {
            let carried = layout.tracks.iter().any(|recorded| {
                recorded.track_id == track.track_id
                    && recorded.children.iter().any(|child| {
                        matches!(child, TrafChild::Opaque(opaque) if opaque.box_type == crate::cenc::SENC)
                    })
            });
            if !carried && track.samples.iter().any(|sample| sample.meta.aux.is_some()) {
                return Err(Error::InvalidInput(
                    "a recorded fragment layout cannot carry new CENC aux",
                ));
            }
        }
    }
    let protections = if options.layout.is_some() {
        ProtectionSets::none()
    } else {
        ProtectionSets::build(tracks)?
    };
    if media_first && !protections.is_empty() {
        return Err(Error::InvalidInput(
            "a fragment whose media precedes its moof cannot be protected",
        ));
    }
    let moof_len;
    let reserve = between
        .len()
        .saturating_add(moof_bytes.len())
        .saturating_add(mdat_header_len)
        .saturating_add(payload_len);
    prefix.reserve(reserve);
    let mut bytes = prefix;
    if media_first {
        write_mdat_header(&mut bytes, payload_len)?;
        write_mdat(&moof, tracks, &mut bytes)?;
        bytes.extend_from_slice(&between);
        bytes.extend_from_slice(&moof_bytes);
        moof_len = first_box_len(&bytes, &MOOF)?;
    } else {
        bytes.extend_from_slice(&moof_bytes);
        write_mdat_header(&mut bytes, payload_len)?;
        write_mdat(&moof, tracks, &mut bytes)?;
        if !protections.is_empty() {
            bytes = protect_within(
                &bytes,
                &protections.protections(),
                &protections.key_groups(),
                tracks.iter().map(|track| track.samples.len()).sum(),
            )?
        }
        moof_len = first_box_len(&bytes, &MOOF)?;
    }
    Ok(Fragment {
        bytes,
        moof_len,
        moof_offset,
    })
}

/// One `moof` in this crate's canonical form: per-sample `trun` fields,
/// `trun`/`tfdt` versions derived from the samples, one run per track and
/// `default-base-is-moof` addressing.
fn canonical_moof(parts: &[TrackFragment<'_>], sequence_number: u32) -> Result<MovieFragmentBox> {
    let mut traf_boxes = Vec::with_capacity(parts.len());
    for part in parts {
        traf_boxes.push(match part {
            TrackFragment::Samples(ft) => sample_traf(ft)?,
            TrackFragment::Empty(empty) => empty_traf(empty),
        });
    }
    Ok(MovieFragmentBox::new(
        MovieFragmentHeaderBox::new(sequence_number),
        traf_boxes,
    ))
}

fn sample_traf(ft: &FragmentTrack<'_>) -> Result<TrackFragmentBox> {
    let description = fragment_description(ft)?;
    let runs = ft
        .samples
        .iter()
        .map(|s| RunSample {
            duration: s.meta.duration,
            size: s.data.len(),
            sync: s.meta.sync,
            composition_offset: s.meta.composition_offset,
        })
        .collect::<Vec<_>>();
    let (tfhd, trun) = media_fragment_run(ft.track_id, runs.into_iter(), description)?;
    let tfdt = TrackFragmentBaseMediaDecodeTimeBox::new_v1(ft.base_decode_time);
    Ok(TrackFragmentBox::new(tfhd, Some(tfdt), vec![trun]))
}

fn empty_traf(empty: &EmptyTrack) -> TrackFragmentBox {
    let tfhd = TrackFragmentHeaderBox::new(
        TFHD_DURATION_IS_EMPTY | TFHD_DEFAULT_BASE_IS_MOOF | TFHD_DEFAULT_SAMPLE_DURATION_PRESENT,
        empty.track_id,
        None,
        None,
        Some(empty.duration),
        None,
        None,
    );
    let tfdt = TrackFragmentBaseMediaDecodeTimeBox::new_v1(empty.base_decode_time);
    TrackFragmentBox::new(tfhd, Some(tfdt), Vec::new())
}

/// One `moof` reproducing `layout`, with every sample value its omitted
/// fields leave to a default checked against that default.
fn layout_moof(
    tracks: &[FragmentTrack<'_>],
    layout: &crate::frag_layout::FragmentLayout,
    sequence_number: u32,
) -> Result<MovieFragmentBox> {
    let mut distinct: Vec<TrackId> = Vec::with_capacity(tracks.len());
    for track_layout in &layout.tracks {
        if !distinct.contains(&track_layout.track_id) {
            distinct.push(track_layout.track_id);
        }
    }
    if distinct.len() != tracks.len() {
        return Err(Error::InvalidInput(
            "the recorded fragment layout does not cover this flush's track set",
        ));
    }
    check_listed(
        layout.children.iter().filter_map(|child| match child {
            MoofChild::Traf(index) => Some(*index),
            _ => None,
        }),
        layout.tracks.len(),
        "the recorded moof child order does not list every traf",
    )?;
    let mut traf_boxes = Vec::with_capacity(layout.tracks.len());
    let mut taken: Vec<(TrackId, usize)> = Vec::with_capacity(tracks.len());
    for (position, track_layout) in layout.tracks.iter().enumerate() {
        let ft = tracks
            .iter()
            .find(|track| track.track_id == track_layout.track_id)
            .ok_or(Error::InvalidInput(
                "the recorded fragment layout names a track this flush does not carry",
            ))?;
        let before = taken
            .iter()
            .find(|(id, _)| *id == ft.track_id)
            .map_or(0, |(_, count)| *count);
        let repeated = layout
            .tracks
            .iter()
            .enumerate()
            .any(|(other, layout)| other != position && layout.track_id == ft.track_id);
        let declared: usize = track_layout.runs.iter().map(|run| run.sample_count).sum();
        let last = layout.tracks[position + 1..]
            .iter()
            .all(|layout| layout.track_id != ft.track_id);
        let slice = if repeated {
            let end = if last {
                ft.samples.len()
            } else {
                before.saturating_add(declared)
            };
            let preceding: u64 = ft
                .samples
                .get(..before)
                .unwrap_or_default()
                .iter()
                .try_fold(0u64, |sum, sample| {
                    sum.checked_add(u64::from(sample.meta.duration))
                })
                .ok_or(Error::TimeOverflow {
                    value: i128::from(ft.base_decode_time) + i128::from(u64::MAX),
                    what: "preceding decode time",
                })?;
            let base_decode_time =
                ft.base_decode_time
                    .checked_add(preceding)
                    .ok_or(Error::TimeOverflow {
                        value: i128::from(ft.base_decode_time) + i128::from(preceding),
                        what: "preceding decode time",
                    })?;
            FragmentTrack {
                samples: ft.samples.get(before..end).ok_or(Error::LayoutMismatch {
                    field: "sample_count",
                    track: ft.track_id,
                    sample: u32::try_from(before).unwrap_or(u32::MAX),
                    expected: u64::try_from(end).unwrap_or(u64::MAX),
                    actual: u64::try_from(ft.samples.len()).unwrap_or(u64::MAX),
                })?,
                base_decode_time,
                ..*ft
            }
        } else {
            *ft
        };
        let used = slice.samples.len();
        traf_boxes.push(layout_track_fragment(&slice, track_layout)?);
        match taken.iter_mut().find(|(id, _)| *id == ft.track_id) {
            Some((_, count)) => *count += used,
            None => taken.push((ft.track_id, used)),
        }
    }
    let mut moof = MovieFragmentBox {
        mfhd: MovieFragmentHeaderBox::new(sequence_number),
        traf: traf_boxes,
        order: layout.children.clone(),
    };
    state_anchored_data_offsets(&mut moof);
    Ok(moof)
}

/// A `traf` whose base is the `moof` start (the first `traf` with no stated
/// base, or one flagged default-base-is-moof) cannot reach its `mdat` without
/// a `data_offset`. A source never lacks it there, but dropping a `traf` that
/// preceded this one can leave it first, so the first run states one; the
/// value is placed later.
fn state_anchored_data_offsets(moof: &mut MovieFragmentBox) {
    let mut first_traf = true;
    for child in moof.child_order_for_rewrite() {
        let MoofChild::Traf(index) = child else {
            continue;
        };
        if let Some(traf) = moof.traf.get_mut(index) {
            let anchored = traf.tfhd.base_data_offset.is_none()
                && (traf.tfhd.flags & TFHD_DEFAULT_BASE_IS_MOOF != 0 || first_traf);
            if anchored && let Some(run) = traf.trun.first_mut() {
                run.data_offset.get_or_insert(0);
            }
        }
        first_traf = false;
    }
}

/// One `traf` as `track_layout` states it.
fn layout_track_fragment(
    ft: &FragmentTrack<'_>,
    track_layout: &crate::frag_layout::TrackFragmentLayout,
) -> Result<TrackFragmentBox> {
    check_listed(
        track_layout
            .children
            .iter()
            .filter_map(|child| match child {
                TrafChild::Trun(index) => Some(*index),
                _ => None,
            }),
        track_layout.runs.len(),
        "the recorded traf child order does not list every run",
    )?;
    check_description(ft, &track_layout.tfhd)?;
    let declared: usize = track_layout.runs.iter().map(|run| run.sample_count).sum();
    if declared != ft.samples.len() {
        return Err(Error::LayoutMismatch {
            field: "sample_count",
            track: ft.track_id,
            sample: u32::try_from(declared).unwrap_or(u32::MAX),
            expected: u64::try_from(declared).unwrap_or(u64::MAX),
            actual: u64::try_from(ft.samples.len()).unwrap_or(u64::MAX),
        });
    }
    let tfhd = TrackFragmentHeaderBox::new(
        track_layout.tfhd.flags,
        ft.track_id,
        track_layout.tfhd.base_data_offset.map(|_| 0),
        track_layout.tfhd.sample_description_index,
        track_layout.tfhd.default_sample_duration,
        track_layout.tfhd.default_sample_size,
        track_layout.tfhd.default_sample_flags,
    );
    let mut runs = Vec::with_capacity(track_layout.runs.len());
    let mut start = 0usize;
    for run in &track_layout.runs {
        let end = start.saturating_add(run.sample_count);
        let samples = ft.samples.get(start..end).ok_or(Error::LayoutMismatch {
            field: "sample_count",
            track: ft.track_id,
            sample: u32::try_from(start).unwrap_or(u32::MAX),
            expected: u64::try_from(end).unwrap_or(u64::MAX),
            actual: u64::try_from(ft.samples.len()).unwrap_or(u64::MAX),
        })?;
        runs.push(layout_run(ft, &tfhd, run, samples, start)?);
        start = end;
    }
    let has_tfdt = track_layout.children.is_empty()
        || track_layout
            .children
            .iter()
            .any(|child| matches!(child, TrafChild::Tfdt));
    let tfdt = if has_tfdt {
        Some(decode_time_box(ft, track_layout.tfdt_version)?)
    } else {
        None
    };
    Ok(TrackFragmentBox {
        tfhd,
        tfdt,
        trun: runs,
        rsot: None,
        order: track_layout.children.clone(),
    })
}

/// The `tfdt` for `ft` in the version the layout states.
fn decode_time_box(
    ft: &FragmentTrack<'_>,
    version: u8,
) -> Result<TrackFragmentBaseMediaDecodeTimeBox> {
    if version == 0 {
        let time = u32::try_from(ft.base_decode_time).map_err(|_| {
            Error::InvalidInput(
                "a version-0 tfdt cannot state this fragment's base media decode time",
            )
        })?;
        return Ok(TrackFragmentBaseMediaDecodeTimeBox::new_v0(time));
    }
    Ok(TrackFragmentBaseMediaDecodeTimeBox::new_v1(
        ft.base_decode_time,
    ))
}

/// One `trun` as `run` states it, with every sample value the run leaves out
/// checked against the default it inherits.
fn layout_run(
    ft: &FragmentTrack<'_>,
    tfhd: &TrackFragmentHeaderBox,
    run: &crate::frag_layout::RunLayout,
    samples: &[SampleData<'_>],
    first_index: usize,
) -> Result<TrackFragmentRunBox> {
    let default_duration = tfhd
        .default_sample_duration
        .unwrap_or(ft.trex.default_sample_duration);
    let default_size = tfhd
        .default_sample_size
        .unwrap_or(ft.trex.default_sample_size);
    let default_flags = tfhd
        .default_sample_flags
        .unwrap_or(ft.trex.default_sample_flags);
    let mut records = Vec::with_capacity(samples.len());
    for (offset, sample) in samples.iter().enumerate() {
        let index = first_index.saturating_add(offset);
        let duration = sample.meta.duration;
        if !run.fields.duration {
            check_mismatch(ft, "sample_duration", index, default_duration, duration)?;
        }
        let size = u32::try_from(sample.data.len()).map_err(|_| {
            Error::InvalidInput("sample larger than the 32-bit trun sample_size field")
        })?;
        if !run.fields.size {
            check_mismatch(ft, "sample_size", index, default_size, size)?;
        }
        let stated_flags = if run.sample_flags.len() == samples.len() {
            run.sample_flags.get(offset)
        } else {
            None
        };
        let flags = match stated_flags {
            Some(&stated) if run.fields.flags => {
                let derived = sample_flags(sample.meta.sync);
                check_mismatch(
                    ft,
                    "sample_flags",
                    index,
                    stated & SAMPLE_FLAG_IS_NON_SYNC,
                    derived & SAMPLE_FLAG_IS_NON_SYNC,
                )?;
                stated
            }
            _ => sample_flags(sample.meta.sync),
        };
        if !run.fields.flags {
            let expected = if offset == 0 {
                run.first_sample_flags.unwrap_or(default_flags)
            } else {
                default_flags
            };
            check_mismatch(
                ft,
                "sample_flags",
                index,
                expected & SAMPLE_FLAG_IS_NON_SYNC,
                flags & SAMPLE_FLAG_IS_NON_SYNC,
            )?;
        }
        let composition_offset = sample.meta.composition_offset;
        if !run.fields.composition_offset {
            check_mismatch(
                ft,
                "sample_composition_time_offset",
                index,
                0,
                composition_offset.unsigned_abs(),
            )?;
        }
        records.push(TrunSample {
            sample_duration: run.fields.duration.then_some(duration),
            sample_size: run.fields.size.then_some(size),
            sample_flags: run.fields.flags.then_some(flags),
            sample_composition_time_offset: run
                .fields
                .composition_offset
                .then_some(i64::from(composition_offset)),
        });
    }
    if run.version == 0
        && let Some((offset, _)) = samples
            .iter()
            .enumerate()
            .find(|(_, sample)| sample.meta.composition_offset < 0)
    {
        return Err(Error::LayoutMismatch {
            field: "trun version",
            track: ft.track_id,
            sample: u32::try_from(first_index.saturating_add(offset)).unwrap_or(u32::MAX),
            expected: 1,
            actual: u64::from(run.version),
        });
    }
    Ok(TrackFragmentRunBox::new(
        run.version,
        if records.is_empty() {
            run.fields.flags()
        } else {
            0
        },
        run.data_offset.then_some(0),
        run.first_sample_flags,
        records,
    )
    .with_trailing(run.trailing.clone()))
}

/// A recorded `tfhd`/`trex` default against the value a sample states.
fn check_mismatch(
    ft: &FragmentTrack<'_>,
    field: &'static str,
    index: usize,
    expected: u32,
    actual: u32,
) -> Result<()> {
    if expected == actual {
        return Ok(());
    }
    Err(Error::LayoutMismatch {
        field,
        track: ft.track_id,
        sample: u32::try_from(index).unwrap_or(u32::MAX),
        expected: u64::from(expected),
        actual: u64::from(actual),
    })
}

/// A recorded child order must list every child its container holds: one the
/// order leaves out would be written without its payload, so its samples would
/// go missing from the `mdat`.
fn check_listed(
    indices: impl Iterator<Item = usize>,
    count: usize,
    missing: &'static str,
) -> Result<()> {
    let listed: Vec<usize> = indices.collect();
    if listed.is_empty() {
        return Ok(());
    }
    let mut seen = vec![false; count];
    for index in listed {
        if let Some(slot) = seen.get_mut(index) {
            *slot = true;
        }
    }
    if seen.iter().any(|listed| !listed) {
        return Err(Error::InvalidInput(missing));
    }
    Ok(())
}

/// The `tfhd.sample_description_index` a recorded layout states against the
/// one every sample uses.
fn check_description(
    ft: &FragmentTrack<'_>,
    tfhd: &crate::frag_layout::TrackFragmentHeaderLayout,
) -> Result<()> {
    let stated = tfhd
        .sample_description_index
        .unwrap_or(ft.trex.sample_description_index);
    for (index, sample) in ft.samples.iter().enumerate() {
        if sample.meta.description_index != stated {
            return Err(Error::LayoutMismatch {
                field: "sample_description_index",
                track: ft.track_id,
                sample: u32::try_from(index).unwrap_or(u32::MAX),
                expected: u64::from(stated),
                actual: u64::from(sample.meta.description_index),
            });
        }
    }
    Ok(())
}

/// Each `traf`'s own samples, by `traf` index: a track named by one `traf`
/// gives it every sample, a track named by several gives each the next run of
/// as many samples as its runs declare (the last takes the rest).
fn traf_samples<'a>(
    moof: &MovieFragmentBox,
    tracks: &[FragmentTrack<'a>],
) -> Result<Vec<FragmentTrack<'a>>> {
    let mut taken: Vec<(TrackId, usize)> = Vec::with_capacity(tracks.len());
    let mut out = Vec::with_capacity(moof.traf.len());
    for (position, traf) in moof.traf.iter().enumerate() {
        let track_id = traf.tfhd.track_id;
        let ft = tracks
            .iter()
            .find(|track| track.track_id == track_id)
            .ok_or(Error::InvalidInput(
                "a moof traf names a track this fragment has no samples for",
            ))?;
        let before = taken
            .iter()
            .find(|(id, _)| *id == track_id)
            .map_or(0, |(_, count)| *count);
        let repeated = moof
            .traf
            .iter()
            .enumerate()
            .any(|(other, traf)| other != position && traf.tfhd.track_id == track_id);
        let slice = if repeated {
            let declared: usize = traf.trun.iter().map(|run| run.samples.len()).sum();
            let last = moof.traf[position + 1..]
                .iter()
                .all(|traf| traf.tfhd.track_id != track_id);
            let end = if last {
                ft.samples.len()
            } else {
                before.saturating_add(declared)
            };
            FragmentTrack {
                samples: ft.samples.get(before..end).ok_or(Error::InvalidInput(
                    "a moof's track fragments state more samples than the fragment carries",
                ))?,
                ..*ft
            }
        } else {
            *ft
        };
        let used = slice.samples.len();
        match taken.iter_mut().find(|(id, _)| *id == track_id) {
            Some((_, count)) => *count += used,
            None => taken.push((track_id, used)),
        }
        out.push(slice);
    }
    Ok(out)
}

/// State each `traf`'s absolute `base_data_offset` and each run's
/// `data_offset` for where the fragment's media will land, in `moof` order.
fn place_payload(
    moof: &mut MovieFragmentBox,
    tracks: &[FragmentTrack<'_>],
    moof_offset: u64,
    layout: Option<&crate::frag_layout::FragmentLayout>,
    payload_start: i64,
) -> Result<()> {
    let mut cursor = payload_start;
    let mut data_end = 0i64;
    let mut first_traf = true;
    let slices = traf_samples(moof, tracks)?;
    for child in moof.child_order_for_rewrite() {
        let MoofChild::Traf(index) = child else {
            continue;
        };
        let traf = moof
            .traf
            .get_mut(index)
            .ok_or(Error::InvalidInput("moof child index out of range"))?;
        let track_id = traf.tfhd.track_id;
        let ft = slices
            .get(index)
            .ok_or(Error::InvalidInput("moof child index out of range"))?;
        let mut delta = layout
            .and_then(|layout| layout.track(track_id))
            .and_then(|track| track.tfhd.base_data_offset)
            .unwrap_or(0);
        if traf.tfhd.base_data_offset.is_some()
            && traf
                .trun
                .first()
                .is_some_and(|run| run.data_offset.is_none())
        {
            delta = cursor;
        }
        if traf.tfhd.base_data_offset.is_none()
            && traf.tfhd.flags & TFHD_DEFAULT_BASE_IS_MOOF == 0
            && !first_traf
        {
            delta = data_end;
        }
        first_traf = false;
        if traf.tfhd.base_data_offset.is_some() {
            delta = delta.max(
                i64::try_from(moof_offset)
                    .map_err(|_| {
                        Error::InvalidInput("moof offset is past the signed 64-bit range")
                    })?
                    .saturating_neg(),
            );
            traf.tfhd.base_data_offset = Some(absolute_base(moof_offset, delta)?);
        }
        let traf_base = delta;
        let mut next = 0usize;
        for run in &mut traf.trun {
            if run.data_offset.is_some() {
                run.data_offset = Some(offset_from_base(cursor, delta)?);
            }
            for _ in 0..run.samples.len() {
                let sample = ft.samples.get(next).ok_or(Error::InvalidInput(
                    "a trun states more samples than the fragment carries",
                ))?;
                cursor =
                    cursor.saturating_add(i64::try_from(sample.data.len()).map_err(|_| {
                        Error::InvalidInput("sample is past the signed 64-bit range")
                    })?);
                next = next.saturating_add(1);
            }
        }
        data_end = data_end.max(if next == 0 { traf_base } else { cursor });
    }
    Ok(())
}

/// The fragment's media, in the `moof`'s `traf` order.
fn mdat_payload_len(moof: &MovieFragmentBox, tracks: &[FragmentTrack<'_>]) -> Result<usize> {
    let slices = traf_samples(moof, tracks)?;
    let mut len = 0usize;
    for child in moof.child_order_for_rewrite() {
        let MoofChild::Traf(index) = child else {
            continue;
        };
        let ft = slices
            .get(index)
            .ok_or(Error::InvalidInput("moof child index out of range"))?;
        for sample in ft.samples {
            len = len.saturating_add(sample.data.len());
        }
    }
    Ok(len)
}

fn write_mdat(
    moof: &MovieFragmentBox,
    tracks: &[FragmentTrack<'_>],
    out: &mut Vec<u8>,
) -> Result<()> {
    let slices = traf_samples(moof, tracks)?;
    for child in moof.child_order_for_rewrite() {
        let MoofChild::Traf(index) = child else {
            continue;
        };
        let ft = slices
            .get(index)
            .ok_or(Error::InvalidInput("moof child index out of range"))?;
        for sample in ft.samples {
            out.extend_from_slice(sample.data);
        }
    }
    Ok(())
}

fn mdat_header_len(payload_len: usize) -> Result<usize> {
    let total = BOX_HEADER_MIN_SIZE
        .checked_add(payload_len)
        .ok_or(Error::InvalidInput(
            "mdat length overflows the address space",
        ))?;
    if total <= u32::MAX as usize {
        Ok(BOX_HEADER_MIN_SIZE)
    } else {
        Ok(BOX_HEADER_MIN_SIZE + LARGESIZE_SIZE)
    }
}

fn write_mdat_header(out: &mut Vec<u8>, payload_len: usize) -> Result<()> {
    let header_len = mdat_header_len(payload_len)?;
    let total = header_len
        .checked_add(payload_len)
        .ok_or(Error::InvalidInput(
            "mdat length overflows the address space",
        ))?;
    if header_len == BOX_HEADER_MIN_SIZE {
        let size = broadcast_core::len::fit_u32(total, "mdat size")?;
        out.extend_from_slice(&size.to_be_bytes());
        out.extend_from_slice(&crate::segments::MDAT);
    } else {
        out.extend_from_slice(&1u32.to_be_bytes());
        out.extend_from_slice(&crate::segments::MDAT);
        let total =
            u64::try_from(total).map_err(|_| Error::InvalidInput("mdat length overflows"))?;
        out.extend_from_slice(&total.to_be_bytes());
    }
    Ok(())
}

/// An absolute `tfhd.base_data_offset` from the `moof`'s offset and a
/// relative delta.
fn absolute_base(moof_offset: u64, delta: i64) -> Result<u64> {
    let base = i128::from(moof_offset) + i128::from(delta);
    u64::try_from(base)
        .map_err(|_| Error::InvalidInput("tfhd.base_data_offset leaves the 64-bit offset range"))
}

/// A `trun.data_offset` from a payload position inside the fragment and the
/// `traf`'s own base delta.
fn offset_from_base(cursor: i64, delta: i64) -> Result<i32> {
    let value = cursor
        .checked_sub(delta)
        .ok_or(Error::InvalidInput("trun data_offset overflows"))?;
    i32::try_from(value).map_err(|_| Error::fragment_too_large(i32::MAX as u64))
}
/// The one-based `stsd` entry a fragment's samples use, when it is not the
/// default one.
///
/// `tfhd.sample_description_index` is stated once per track fragment, so a run
/// whose samples disagree cannot be expressed and is refused rather than
/// silently rewritten with the first sample's entry.
fn fragment_description(ft: &FragmentTrack<'_>) -> Result<Option<u32>> {
    let mut entries = ft
        .samples
        .iter()
        .map(|sample| sample.meta.description_index);
    let Some(first) = entries.next() else {
        return Ok(None);
    };
    if entries.any(|index| index != first) {
        return Err(Error::InvalidInput(
            "one track fragment mixes sample_description_index values",
        ));
    }
    Ok((first != TREX_DEFAULT_DESCRIPTION_INDEX).then_some(first))
}

/// The first box of `bytes` whose type is `fourcc`, as its declared length.
fn first_box_len(bytes: &[u8], fourcc: &[u8; BOX_TYPE_SIZE]) -> Result<usize> {
    for step in crate::BoxIter::new(bytes) {
        let item = step?;
        if item.header.box_type.is(fourcc) {
            return Ok(item.end - item.start);
        }
    }
    Err(Error::UnexpectedBox { expected: "moof" })
}

/// Serialize the caller's event boxes, in order.
fn event_bytes(events: &[EmsgBox<'_>]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    for event in events {
        out.extend_from_slice(&event.to_vec()?);
    }
    Ok(out)
}

/// One sample of a fragment's `trun`, as the box builder describes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunSample {
    /// `sample_duration`, in the track timescale.
    pub duration: u32,
    /// Coded size in bytes.
    pub size: usize,
    /// Sync sample (random-access point).
    pub sync: bool,
    /// `pts - dts` composition offset.
    pub composition_offset: i32,
}

/// The `tfhd` + `trun` every media-fragment writer emits for one track:
/// per-sample duration/size/flags, with a v1 signed composition offset only
/// when some sample has a non-zero one (B-frames), `default-base-is-moof`
/// addressing and a placeholder `data_offset` of 0 for the caller to patch
/// once the `moof` size is known.
pub fn media_fragment_run(
    track_id: TrackId,
    samples: impl Iterator<Item = RunSample> + Clone,
    description_index: Option<u32>,
) -> Result<(TrackFragmentHeaderBox, TrackFragmentRunBox)> {
    let any_cts = samples.clone().any(|s| s.composition_offset != 0);
    let mut run_samples = Vec::new();
    for s in samples {
        run_samples.push(TrunSample {
            sample_duration: Some(s.duration),
            sample_size: Some(u32::try_from(s.size).map_err(|_| {
                Error::InvalidInput("sample larger than the 32-bit trun sample_size field")
            })?),
            sample_flags: Some(if s.sync {
                SAMPLE_FLAGS_SYNC
            } else {
                SAMPLE_FLAGS_NON_SYNC
            }),
            sample_composition_time_offset: any_cts.then_some(i64::from(s.composition_offset)),
        });
    }
    let mut tr_flags = TRUN_DATA_OFFSET_PRESENT
        | TRUN_SAMPLE_DURATION_PRESENT
        | TRUN_SAMPLE_SIZE_PRESENT
        | TRUN_SAMPLE_FLAGS_PRESENT;
    // Version 1 carries a signed composition offset (needed for B-frames).
    let version = if any_cts {
        tr_flags |= TRUN_SAMPLE_COMPOSITION_TIME_OFFSET_PRESENT;
        1u8
    } else {
        0u8
    };
    let trun = TrackFragmentRunBox::new(version, tr_flags, Some(0), None, run_samples);
    let tfhd = TrackFragmentHeaderBox::new(
        TFHD_DEFAULT_BASE_IS_MOOF,
        track_id,
        None,
        description_index,
        None,
        None,
        None,
    );
    Ok((tfhd, trun))
}

/// The owned `senc` entry lists for one fragment's protected tracks.
struct ProtectionSets {
    entries: Vec<Vec<SampleEncryptionEntry>>,
    keyed: Vec<Vec<Option<MultiKeySampleInfo>>>,
    groups: Vec<Vec<Option<Arc<SampleEncryptionGroupEntry>>>>,
    track_ids: Vec<TrackId>,
    per_sample_iv_sizes: Vec<u8>,
}

fn check_keyed_aux(aux: &super::SampleAux) -> Result<()> {
    let group_is_multi = aux
        .encryption_group
        .as_deref()
        .is_some_and(SampleEncryptionGroupEntry::is_multi_key);
    match (&aux.multi_key, group_is_multi) {
        (Some(info), true) => {
            let keys = aux
                .encryption_group
                .as_deref()
                .map_or(&[][..], |g| g.keys());
            for iv in &info.ivs {
                let key = usize::from(iv.key_index)
                    .checked_sub(1)
                    .and_then(|position| keys.get(position))
                    .ok_or(Error::InvalidInput(
                        "a multi-key IV names a key its seig group does not list",
                    ))?;
                if usize::from(key.per_sample_iv_size()) != iv.initialization_vector.len() {
                    return Err(Error::InvalidInput(
                        "a multi-key IV differs in size from its key's Per_Sample_IV_Size",
                    ));
                }
            }
            Ok(())
        }
        (None, false) => Ok(()),
        _ => Err(Error::InvalidInput(
            "a sample's keyed senc entry and its seig group disagree on the multi-key form",
        )),
    }
}

impl ProtectionSets {
    /// Collect each track that carries CENC aux. Every sample of such a track
    /// must carry an entry. The initialization vectors of the samples the
    /// track's `tenc` covers must agree in size, and a sample in a `seig`
    /// group carries the width that group states (Common Encryption, de facto).
    fn build(tracks: &[FragmentTrack<'_>]) -> Result<Self> {
        let mut entries = Vec::new();
        let mut keyed = Vec::new();
        let mut groups = Vec::new();
        let mut track_ids = Vec::new();
        let mut per_sample_iv_sizes = Vec::new();
        for ft in tracks {
            if !ft.samples.iter().any(|s| s.meta.aux.is_some()) {
                continue;
            }
            let mut track_entries = Vec::with_capacity(ft.samples.len());
            let mut track_groups = Vec::with_capacity(ft.samples.len());
            let mut track_keyed = Vec::with_capacity(ft.samples.len());
            let mut iv_size: Option<usize> = None;
            let mut first_len: Option<usize> = None;
            for sample in ft.samples {
                let aux = sample.meta.aux.as_ref().ok_or(Error::InvalidInput(
                    "every sample of a protected track must carry CENC aux",
                ))?;
                check_keyed_aux(aux)?;
                let len = aux.initialization_vector.len();
                if aux.multi_key.is_none() {
                    first_len.get_or_insert(len);
                }
                match &aux.encryption_group {
                    Some(group)
                        if group
                            .single_key()
                            .is_some_and(|key| usize::from(key.per_sample_iv_size()) != len) =>
                    {
                        return Err(Error::InvalidInput(
                            "a sample's initialization vector differs in size from its seig group's Per_Sample_IV_Size",
                        ));
                    }
                    Some(_) => {}
                    None => match iv_size {
                        None => iv_size = Some(len),
                        Some(size) if size != len => {
                            return Err(Error::InvalidInput(
                                "a protected track's per-sample initialization vectors differ in size",
                            ));
                        }
                        Some(_) => {}
                    },
                }
                track_groups.push(aux.encryption_group.clone());
                track_keyed.push(aux.multi_key.as_deref().cloned());
                track_entries.push(SampleEncryptionEntry {
                    initialization_vector: aux.initialization_vector.clone(),
                    subsamples: aux.subsamples.clone(),
                });
            }
            let size = u8::try_from(iv_size.or(first_len).unwrap_or(0)).map_err(|_| {
                Error::InvalidInput(
                    "per-sample initialization vector longer than the 8-bit senc field",
                )
            })?;
            entries.push(track_entries);
            keyed.push(track_keyed);
            groups.push(track_groups);
            track_ids.push(ft.track_id);
            per_sample_iv_sizes.push(size);
        }
        Ok(Self {
            entries,
            keyed,
            groups,
            track_ids,
            per_sample_iv_sizes,
        })
    }

    fn none() -> Self {
        Self {
            entries: Vec::new(),
            keyed: Vec::new(),
            groups: Vec::new(),
            track_ids: Vec::new(),
            per_sample_iv_sizes: Vec::new(),
        }
    }

    fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn protections(&self) -> Vec<FragmentProtection<'_>> {
        self.track_ids
            .iter()
            .enumerate()
            .map(|(i, &track_id)| FragmentProtection {
                track_id,
                entries: &self.entries[i],
                per_sample_iv_size: self.per_sample_iv_sizes[i],
            })
            .collect()
    }
}

impl ProtectionSets {
    fn key_groups(&self) -> Vec<FragmentKeyGroups<'_>> {
        self.track_ids
            .iter()
            .enumerate()
            .map(|(i, &track_id)| FragmentKeyGroups {
                track_id,
                samples: &self.groups[i],
                keyed: &self.keyed[i],
            })
            .collect()
    }
}

/// The `seig` group entry (key rotation) of each sample of one track's
/// fragment, for [`protect_media_segment_grouped`].
pub struct FragmentKeyGroups<'a> {
    /// The `tfhd.track_id` of the `traf`.
    pub track_id: TrackId,
    /// One element per sample of this fragment in decode order; `None` where
    /// the track's `tenc` applies.
    pub samples: &'a [Option<Arc<SampleEncryptionGroupEntry>>],
    /// One element per sample: the keyed `senc` entry of a sample whose group
    /// is the multi-key `seig` form (ISO/IEC 23001-7:2016/Amd 1:2019 7.2.2,
    /// `private/specs-verified/mpeg/isobmff/cenc/iso-iec-23001-7-2016-amd1-2019-preview.md`),
    /// `None` for every other sample. Empty when no sample is multi-key.
    pub keyed: &'a [Option<MultiKeySampleInfo>],
}

/// One protected track's per-sample CENC aux info for a single movie
/// fragment, for [`protect_media_segment`] — the movie-fragment half of the
/// muxer's CENC emission.
pub struct FragmentProtection<'a> {
    /// The `tfhd.track_id` of the `traf` to protect.
    pub track_id: TrackId,
    /// Per-sample IV + subsample map for **this fragment's samples only**, in
    /// decode order. Must have exactly as many entries as the matching
    /// `traf`'s total `trun` sample count (checked).
    pub entries: &'a [SampleEncryptionEntry],
    /// [`crate::cenc::TrackEncryptionBox::default_per_sample_iv_size`] for
    /// this track — the fixed IV length written into `senc`.
    pub per_sample_iv_size: u8,
}

/// The `senc`/`saiz`/`saio` triple built for one protected `traf`.
struct CencFragmentBoxes {
    senc: FragmentSenc,
    saiz: crate::cenc::SampleAuxInfoSizesBox,
    saio: crate::cenc::SampleAuxInfoOffsetsBox,
}

enum FragmentSenc {
    Plain(crate::cenc::SampleEncryptionBox),
    Keyed(crate::cenc::KeyedSampleEncryptionBox),
}

impl FragmentSenc {
    fn serialized_len(&self) -> usize {
        match self {
            Self::Plain(senc) => senc.serialized_len(),
            Self::Keyed(senc) => senc.serialized_len(),
        }
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        match self {
            Self::Plain(senc) => senc.serialize_into(buf),
            Self::Keyed(senc) => senc.serialize_into(buf),
        }
    }
}

impl CencFragmentBoxes {
    fn added_len(&self) -> usize {
        self.senc.serialized_len() + self.saiz.serialized_len() + self.saio.serialized_len()
    }
}

/// Build the `senc`/`saiz`/`saio` boxes for one protected track's fragment,
/// or `None` when this track's fragment has nothing meaningful for them to
/// carry (Common Encryption, de facto).
///
/// `senc`'s syntax writes, per sample, `InitializationVector[Per_Sample_IV_Size]`
/// then — only when `UseSubSampleEncryption` is set — a subsample map. When a
/// track uses a constant IV (`per_sample_iv_size == 0`, the per-sample IV lives
/// once in `tenc.default_constant_IV`) *and* whole-sample protection (no
/// subsample split), every one of `senc`'s entries is zero bytes wide: exactly
/// the shape [`crate::cenc::SampleEncryptionBox::parse_body`] rejects. There is
/// nothing such a fragment needs the triple for, so it is omitted rather than
/// emitted unparseable.
///
/// `saio.offsets[0]` is a placeholder (`0`) — [`protect_media_segment`]
/// back-patches it once every box's final position in the rebuilt `moof` is
/// known.
/// `saiz` versions by the width of the sizes they carry (ISO/IEC 14496-12:2026 8.7.8.2).
const SAIZ_VERSION_8_BIT: u8 = 0;
const SAIZ_VERSION_16_BIT: u8 = 1;
const SAIZ_VERSION_32_BIT: u8 = 2;

fn build_cenc_fragment_boxes(
    p: &FragmentProtection<'_>,
    keyed: &[Option<MultiKeySampleInfo>],
) -> Result<Option<CencFragmentBoxes>> {
    if !keyed.is_empty() && keyed.len() != p.entries.len() {
        return Err(Error::InvalidInput(
            "protect_media_segment: keyed entries must match the fragment's sample count",
        ));
    }
    let multi = keyed.iter().any(Option::is_some);
    let use_subsamples = multi || p.entries.iter().any(|e| !e.subsamples.is_empty());
    if !use_subsamples && p.entries.iter().all(|e| e.initialization_vector.is_empty()) {
        return Ok(None);
    }
    let flags = if use_subsamples {
        crate::cenc::SENC_FLAG_USE_SUBSAMPLE_ENCRYPTION
    } else {
        0
    };
    let senc = if multi {
        let entries = keyed
            .iter()
            .map(|entry| {
                entry.clone().ok_or(Error::InvalidInput(
                    "a fragment track mixes multi-key and single-key samples, which the version 1 senc cannot state",
                ))
            })
            .collect::<Result<Vec<_>>>()?;
        FragmentSenc::Keyed(crate::cenc::KeyedSampleEncryptionBox::new(flags, entries))
    } else {
        FragmentSenc::Plain(crate::cenc::SampleEncryptionBox {
            version: 0,
            flags,
            per_sample_iv_size: p.per_sample_iv_size,
            entries: p.entries.to_vec(),
        })
    };

    let mut sizes = Vec::with_capacity(p.entries.len());
    for (index, e) in p.entries.iter().enumerate() {
        let mut sz = e.initialization_vector.len();
        if use_subsamples {
            sz += SAIZ_SUBSAMPLE_COUNT_SIZE + e.subsamples.len() * SAIZ_SUBSAMPLE_ENTRY_SIZE;
        }
        if let Some(Some(info)) = keyed.get(index) {
            sz = info.encoded_len();
        }
        sizes.push(broadcast_core::len::fit_u32(sz, "saiz sample_info_size")?);
    }
    let widest = sizes.iter().copied().max().unwrap_or(0);
    let saiz_version = if widest <= u32::from(u8::MAX) {
        SAIZ_VERSION_8_BIT
    } else if widest <= u32::from(u16::MAX) {
        SAIZ_VERSION_16_BIT
    } else {
        SAIZ_VERSION_32_BIT
    };

    let uniform = sizes
        .first()
        .copied()
        .filter(|first| sizes.iter().all(|s| s == first));
    let sample_count = broadcast_core::len::fit_u32(sizes.len(), "saiz sample_count")?;
    let aux_type = multi.then_some(0);
    let aux_parameter = multi.then_some(crate::cenc::AUX_INFO_TYPE_PARAMETER_MULTI_KEY);
    let saiz = crate::cenc::SampleAuxInfoSizesBox::new(
        saiz_version,
        u32::from(multi),
        aux_type,
        aux_parameter,
        uniform.unwrap_or(0),
        sample_count,
        if uniform.is_some() { Vec::new() } else { sizes },
    );
    let saio = crate::cenc::SampleAuxInfoOffsetsBox {
        version: 0,
        flags: u32::from(multi),
        aux_info_type: aux_type,
        aux_info_type_parameter: aux_parameter,
        offsets: vec![0u64],
    };
    Ok(Some(CencFragmentBoxes { senc, saiz, saio }))
}

/// Rewrite an already-built **single-fragment** media segment (`styp`
/// [+ `emsg`*] + one `moof` + `mdat`) so each track named in `protections`
/// gets CENC `senc`/`saiz`/`saio` boxes appended to its `traf.
///
/// A track whose fragment has nothing for those boxes to carry (constant IV +
/// whole-sample protection) is left unmodified entirely; its samples are still
/// encrypted, decryptable from `tenc`'s `default_constant_IV` alone.
///
/// Only the buffer's *first* `moof` is located and rewritten — a buffer
/// containing more than one `moof` is not supported; any `moof`s beyond the
/// first are copied through untouched as part of the verbatim suffix.
///
/// Every `trun.data_offset` in the (possibly-grown) `moof` — protected track
/// or not — is shifted by the exact number of bytes the new boxes add, so
/// every sample in the unchanged `mdat` still resolves against the
/// `default-base-is-moof` base. `media_segment` may be a bare
/// `styp`+`moof`+`mdat` triple or a larger buffer with more boxes before/after
/// (e.g. a whole init-segment-prefixed output) — only the (first) `moof` span
/// is touched; everything before and after it is copied through verbatim.
/// Returns the input unchanged when `protections` is empty.
pub fn protect_media_segment(
    media_segment: &[u8],
    protections: &[FragmentProtection<'_>],
    limits: &Limits,
) -> Result<Vec<u8>> {
    protect_media_segment_grouped(media_segment, protections, &[], limits)
}

/// [`protect_media_segment`] for a track under key rotation: each track named
/// in `key_groups` whose samples sit in `seig` groups also gets the `sgpd` and
/// `sbgp` boxes that state them (ISO/IEC 23001-7, ISO/IEC 14496-12:2026
/// §8.9), appended after its `saio`, so a reader gives every sample its own
/// key and IV width back.
pub fn protect_media_segment_grouped(
    media_segment: &[u8],
    protections: &[FragmentProtection<'_>],
    key_groups: &[FragmentKeyGroups<'_>],
    limits: &Limits,
) -> Result<Vec<u8>> {
    protect_within(
        media_segment,
        protections,
        key_groups,
        limits.max_zero_width_trun_samples,
    )
}

fn protect_within(
    media_segment: &[u8],
    protections: &[FragmentProtection<'_>],
    key_groups: &[FragmentKeyGroups<'_>],
    zero_width_budget: usize,
) -> Result<Vec<u8>> {
    if protections.is_empty() {
        return Ok(media_segment.to_vec());
    }

    let mut prefix_len = 0usize;
    let mut moof_len = None;
    for step in crate::BoxIter::new(media_segment) {
        let box_ref = step?;
        let size = box_ref.end - box_ref.start;
        if box_ref.header.box_type.is(&MOOF) {
            moof_len = Some(size);
            break;
        }
        prefix_len += size;
    }
    let moof_len = moof_len.ok_or(Error::UnexpectedBox { expected: "moof" })?;
    let moof_bytes = &media_segment[prefix_len..prefix_len + moof_len];
    let suffix = &media_segment[prefix_len + moof_len..];

    let mut moof = MovieFragmentBox::parse_body_budgeted(
        crate::box_types::parse_box(moof_bytes)?.0.body,
        &mut { zero_width_budget },
    )?;

    let mut built: Vec<Option<CencFragmentBoxes>> = (0..moof.traf.len()).map(|_| None).collect();
    for p in protections {
        let idx = moof
            .traf
            .iter()
            .position(|t| t.tfhd.track_id == p.track_id)
            .ok_or(Error::InvalidInput(
                "protect_media_segment: track_id not present in moof",
            ))?;
        let sample_count: usize = moof.traf[idx].trun.iter().map(|r| r.samples.len()).sum();
        if sample_count != p.entries.len() {
            return Err(Error::InvalidInput(
                "protect_media_segment: entries.len() must equal the traf's total trun sample count",
            ));
        }
        // A `traf` that already carries a CENC `senc`/`saiz`/`saio` would end
        // up with a *second* set, and a decryptor has no way to tell which
        // pair applies (§12.3 defines one `senc` per `traf`). Protection is
        // idempotent-by-rejection: the caller must strip the existing triple.
        // `senc` is CENC by definition; `saiz`/`saio` are generic
        // auxiliary-information boxes (§8.7.8/§8.7.9) identified by
        // `aux_info_type`, so only a CENC-typed pair (or one with the field
        // absent, which §8.7.8.2 defines as `cenc`) collides.
        for child in &moof.traf[idx].order {
            let TrafChild::Opaque(o) = child else {
                continue;
            };
            let collides = match o.box_type {
                SENC => true,
                SAIZ | SAIO => {
                    let multi_key_pair = aux_info_type_of(&o.data, &o.box_type)
                        == Some([0; crate::box_types::BOX_TYPE_SIZE])
                        && aux_info_type_parameter_of(&o.data, &o.box_type)
                            == Some(crate::cenc::AUX_INFO_TYPE_PARAMETER_MULTI_KEY);
                    multi_key_pair
                        || aux_info_type_of(&o.data, &o.box_type)
                            .is_none_or(|ty| CENC_AUX_INFO_TYPES.contains(&ty))
                }
                _ => false,
            };
            if collides {
                return Err(Error::InvalidInput(
                    "protect_media_segment: traf already carries a CENC senc/saiz/saio",
                ));
            }
        }
        let keyed = key_groups
            .iter()
            .find(|g| g.track_id == p.track_id)
            .map_or(&[][..], |g| g.keyed);
        built[idx] = build_cenc_fragment_boxes(p, keyed)?;
    }
    let mut seig: Vec<
        Option<(
            crate::sample_groups::SampleGroupDescriptionBox,
            crate::sample_groups::SampleToGroupBox,
        )>,
    > = (0..moof.traf.len()).map(|_| None).collect();
    for g in key_groups {
        let idx = moof
            .traf
            .iter()
            .position(|t| t.tfhd.track_id == g.track_id)
            .ok_or(Error::InvalidInput(
                "protect_media_segment: key group track_id not present in moof",
            ))?;
        let sample_count: usize = moof.traf[idx].trun.iter().map(|r| r.samples.len()).sum();
        if sample_count != g.samples.len() {
            return Err(Error::InvalidInput(
                "protect_media_segment: key groups must equal the traf's total trun sample count",
            ));
        }
        seig[idx] = crate::seig::fragment_boxes(g.samples)?;
    }
    let seig_len = |i: usize| {
        seig.get(i)
            .and_then(Option::as_ref)
            .map_or(0, |(sgpd, sbgp)| {
                sgpd.serialized_len() + sbgp.serialized_len()
            })
    };

    // Pass A: each traf's "base" (tfhd/tfdt/trun plus its own opaque children)
    // length, and its final length once its senc/saiz/saio are appended.
    let base_lens: Vec<usize> = moof.traf.iter().map(|t| t.serialized_len()).collect();
    let final_lens: Vec<usize> = base_lens
        .iter()
        .zip(&built)
        .enumerate()
        .map(|(i, (&base, b))| {
            base + b.as_ref().map(CencFragmentBoxes::added_len).unwrap_or(0) + seig_len(i)
        })
        .collect();

    // The rebuilt `moof` in wire order. A `moof` may carry opaque children
    // (`meta`, `pssh`, a `uuid`) at any position; the rebuilt length includes
    // those bytes.
    let order = moof.child_order_for_rewrite();
    let new_moof_len = BOX_HEADER_MIN_SIZE
        + order
            .iter()
            .map(|child| match child {
                MoofChild::Mfhd => moof.mfhd.serialized_len(),
                MoofChild::Traf(i) => final_lens.get(*i).copied().unwrap_or(0),
                MoofChild::Opaque(o) => o.serialized_len(),
            })
            .sum::<usize>();
    let delta = new_moof_len as i64 - moof_len as i64;

    // Pass B: compute each protected traf's saio.offset[0] (moof-relative) in
    // the same wire order pass C writes, and shift every trun.data_offset by
    // `delta`.
    let mut running = BOX_HEADER_MIN_SIZE as u64;
    for child in &order {
        let traf_index = match child {
            MoofChild::Mfhd => {
                running += moof.mfhd.serialized_len() as u64;
                continue;
            }
            MoofChild::Opaque(o) => {
                running += o.serialized_len() as u64;
                continue;
            }
            MoofChild::Traf(i) => *i,
        };
        let Some(traf) = moof.traf.get_mut(traf_index) else {
            return Err(Error::InvalidInput(
                "protect_media_segment: moof child index out of range",
            ));
        };
        if let Some(b) = built[traf_index].as_mut() {
            let senc_start = running + base_lens[traf_index] as u64;
            b.saio.offsets[0] = senc_start + SENC_ENTRIES_OFFSET;
        }
        running += final_lens[traf_index] as u64;

        for run in &mut traf.trun {
            if run.tr_flags & TRUN_DATA_OFFSET_PRESENT != 0 {
                let current = run.data_offset.ok_or(Error::InvalidInput(
                    "protect_media_segment: trun declares data_offset but carries none",
                ))?;
                let shifted = i64::from(current)
                    .checked_add(delta)
                    .and_then(|v| i32::try_from(v).ok())
                    .ok_or(Error::InvalidInput(
                        "protect_media_segment: trun.data_offset leaves the 32-bit field",
                    ))?;
                run.data_offset = Some(shifted);
            }
        }
    }
    // Pass C: serialize the rebuilt moof. A protected traf's own leading size
    // field is back-patched to the final length once senc/saiz/saio have been
    // appended; every child keeps its parsed order.
    let mut moof_out = vec![0u8; new_moof_len];
    let moof_size = broadcast_core::len::fit_u32(new_moof_len, "moof size")?;
    moof_out[0..4].copy_from_slice(&moof_size.to_be_bytes());
    moof_out[4..8].copy_from_slice(&MOOF);
    let mut c = BOX_HEADER_MIN_SIZE;
    for child in moof.child_order_for_rewrite() {
        match child {
            MoofChild::Mfhd => c += moof.mfhd.serialize_into(&mut moof_out[c..])?,
            MoofChild::Traf(i) => {
                let start = c;
                let traf = moof.traf.get(i).ok_or(Error::InvalidInput(
                    "protect_media_segment: moof child index out of range",
                ))?;
                c += traf.serialize_into(&mut moof_out[c..])?;
                let cenc = built.get(i).and_then(|b| b.as_ref());
                let groups = seig.get(i).and_then(Option::as_ref);
                if cenc.is_some() || groups.is_some() {
                    if let Some(b) = cenc {
                        c += b.senc.serialize_into(&mut moof_out[c..])?;
                        c += b.saiz.serialize_into(&mut moof_out[c..])?;
                        c += b.saio.serialize_into(&mut moof_out[c..])?;
                    }
                    if let Some((sgpd, sbgp)) = groups {
                        c += sgpd.serialize_into(&mut moof_out[c..])?;
                        c += sbgp.serialize_into(&mut moof_out[c..])?;
                    }
                    let final_len = broadcast_core::len::fit_u32(c - start, "traf size")?;
                    moof_out[start..start + core::mem::size_of::<u32>()]
                        .copy_from_slice(&final_len.to_be_bytes());
                }
            }
            MoofChild::Opaque(ref o) => c += o.serialize_into(&mut moof_out[c..])?,
        }
    }
    if c != new_moof_len {
        return Err(Error::InvalidInput(
            "moof length/senc offset consistency check failed",
        ));
    }

    let mut out = Vec::with_capacity(prefix_len + new_moof_len + suffix.len());
    out.extend_from_slice(&media_segment[..prefix_len]);
    out.extend_from_slice(&moof_out);
    out.extend_from_slice(suffix);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cenc::{SENC_FLAG_USE_SUBSAMPLE_ENCRYPTION, SampleEncryptionBox, SubSampleEntry};
    use crate::movie_fragment::{TRUN_SAMPLE_SIZE_PRESENT, TrunSample};
    use alloc::vec;

    fn sample(composition_offset: i32) -> RunSample {
        RunSample {
            duration: 1_000,
            size: 40,
            sync: true,
            composition_offset,
        }
    }

    #[test]
    fn a_trun_data_offset_out_of_range_is_a_typed_fragment_limit() {
        let error = offset_from_base(0, i64::MAX).expect_err("out of range");
        assert!(matches!(error, Error::FragmentTooLarge { .. }), "{error:?}");
    }

    #[test]
    fn mdat_header_len_matches_a_largesize_header() {
        let payload_len = u32::MAX as usize - BOX_HEADER_MIN_SIZE + 1;
        let header_len = mdat_header_len(payload_len).expect("header length");
        let mut header = Vec::new();
        write_mdat_header(&mut header, payload_len).expect("header");
        assert_eq!(header.len(), header_len, "offsets use the written header");
        assert_eq!(
            u32::from_be_bytes(header[..4].try_into().expect("size")),
            1,
            "a payload past 32 bits uses largesize"
        );
        assert_eq!(&header[4..8], &crate::segments::MDAT);
        assert_eq!(
            u64::from_be_bytes(header[8..16].try_into().expect("largesize")),
            u64::try_from(BOX_HEADER_MIN_SIZE + LARGESIZE_SIZE + payload_len).expect("size")
        );
        assert!(header_len > BOX_HEADER_MIN_SIZE);
    }

    #[test]
    fn a_recorded_trun_tail_survives_layout_run() {
        let meta = SampleMeta {
            duration: 1_000,
            sync: true,
            description_index: 1,
            ..SampleMeta::default()
        };
        let data = SampleData {
            meta: &meta,
            data: &[0xA5],
        };
        let track = FragmentTrack {
            track_id: TrackId::new(1),
            base_decode_time: 0,
            samples: &[data],
            trex: TrexDefaults::default(),
        };
        let tfhd = TrackFragmentHeaderBox::new(0, TrackId::new(1), None, None, None, None, None);
        let tail = vec![0xA5; 28];
        let run = crate::frag_layout::RunLayout {
            version: 0,
            fields: crate::frag_layout::RunFields::from_flags(0x0000_0300),
            data_offset: true,
            first_sample_flags: None,
            sample_flags: Vec::new(),
            sample_count: 1,
            trailing: tail.clone(),
        };
        let trun = layout_run(&track, &tfhd, &run, &[data], 0).expect("recorded run");
        assert_eq!(trun.trailing(), tail, "the tail is written back");
        assert_eq!(
            trun.try_to_bytes().expect("serialize").len() - 8,
            20 + tail.len(),
            "the written box accounts for the tail"
        );
    }

    #[test]
    fn media_fragment_run_serializes_the_derived_trun_flags() {
        let flags_of = |offset: i32| {
            let (_, trun) = media_fragment_run(
                TrackId::new(1),
                [sample(offset), sample(offset)].into_iter(),
                None,
            )
            .expect("two-sample run");
            let bytes = trun.try_to_bytes().expect("serialize trun");
            u32::from_be_bytes([0, bytes[9], bytes[10], bytes[11]])
        };
        // data-offset-present (0x000001) | sample-duration (0x000100) |
        // sample-size (0x000200) | sample-flags (0x000400).
        assert_eq!(flags_of(0), 0x0000_0701);
        // plus sample-composition-time-offset-present (0x000800).
        assert_eq!(flags_of(1), 0x0000_0F01);
    }

    /// A constant-IV (`per_sample_iv_size == 0`), whole-sample-protected
    /// (`subsamples` empty) track has nothing for `senc` to carry: every one
    /// of `sample_count`'s entries would be zero bytes wide. That degenerate
    /// shape is exactly what the `senc` parser rejects, so the builder must
    /// return `None`.
    #[test]
    fn build_cenc_fragment_boxes_omits_senc_for_constant_iv_whole_sample() {
        let degenerate_senc_body: [u8; 4] = 2u32.to_be_bytes();
        let rejected = SampleEncryptionBox::parse_body(&degenerate_senc_body, 0, 0, 0);
        assert!(
            matches!(rejected, Err(Error::InvalidInput(_))),
            "this crate's own senc parser must reject a sample_count with no backing per-sample \
             bytes, got {rejected:?}"
        );

        let entries = vec![
            SampleEncryptionEntry {
                initialization_vector: Vec::new(),
                subsamples: Vec::new(),
            },
            SampleEncryptionEntry {
                initialization_vector: Vec::new(),
                subsamples: Vec::new(),
            },
        ];
        let protection = FragmentProtection {
            track_id: TrackId::new(1),
            entries: &entries,
            per_sample_iv_size: 0,
        };
        assert!(
            build_cenc_fragment_boxes(&protection, &[])
                .expect("must not error")
                .is_none()
        );
    }

    /// End-to-end: [`protect_media_segment`] over a constant-IV,
    /// whole-sample-protected track must leave the `moof` byte-identical to
    /// the unprotected input.
    #[test]
    fn protect_media_segment_constant_iv_whole_sample_round_trips_with_no_senc() {
        const TRACK_ID: u32 = 1;

        let tfhd =
            TrackFragmentHeaderBox::new(0, TrackId::new(TRACK_ID), None, None, None, None, None);
        let trun = TrackFragmentRunBox::new(
            0,
            TRUN_SAMPLE_SIZE_PRESENT,
            None,
            None,
            vec![
                TrunSample {
                    sample_duration: None,
                    sample_size: Some(4),
                    sample_flags: None,
                    sample_composition_time_offset: None,
                },
                TrunSample {
                    sample_duration: None,
                    sample_size: Some(4),
                    sample_flags: None,
                    sample_composition_time_offset: None,
                },
            ],
        );
        let traf = TrackFragmentBox::new(tfhd, None, vec![trun]);
        let moof = MovieFragmentBox::new(MovieFragmentHeaderBox::new(1), vec![traf]);
        let unprotected = moof.try_to_bytes().expect("serialize moof");

        let entries = vec![
            SampleEncryptionEntry {
                initialization_vector: Vec::new(),
                subsamples: Vec::new(),
            },
            SampleEncryptionEntry {
                initialization_vector: Vec::new(),
                subsamples: Vec::new(),
            },
        ];
        let protection = FragmentProtection {
            track_id: TrackId::new(TRACK_ID),
            entries: &entries,
            per_sample_iv_size: 0,
        };

        let protected =
            protect_media_segment(&unprotected, &[protection], &crate::limits::TEST_LIMITS)
                .expect("must not error on a constant-IV whole-sample track");
        assert_eq!(
            protected, unprotected,
            "no senc/saiz/saio bytes must be appended when there is nothing for them to carry"
        );

        let reparsed =
            MovieFragmentBox::parse_body_budgeted(&protected[BOX_HEADER_MIN_SIZE..], &mut {
                crate::limits::TEST_LIMITS.max_zero_width_trun_samples
            })
            .expect("protected output must still parse as a valid moof");
        assert_eq!(reparsed.traf.len(), 1);
        assert_eq!(reparsed.traf[0].trun[0].samples.len(), 2);
    }

    /// The `saiz` `sample_info_size` is the per-sample IV length plus, under
    /// subsample encryption, a 2-byte count and a 6-byte entry per subsample,
    /// and the width of `saiz` follows the largest: 255 stays version 0, 256 is
    /// version 1 and past 65535 version 2 (ISO/IEC 14496-12:2026 §8.7.8.2).
    #[test]
    fn build_cenc_fragment_boxes_sizes_each_sample_aux_info() {
        let entry = |iv: u8, subsamples: usize| SampleEncryptionEntry {
            initialization_vector: vec![0x11; usize::from(iv)],
            subsamples: (0..subsamples)
                .map(|i| SubSampleEntry {
                    bytes_of_clear_data: i as u16,
                    bytes_of_protected_data: 0,
                })
                .collect(),
        };
        let entries = vec![entry(8, 1), entry(8, 3), entry(8, 0)];
        let protection = FragmentProtection {
            track_id: TrackId::new(1),
            entries: &entries,
            per_sample_iv_size: 8,
        };
        let built = build_cenc_fragment_boxes(&protection, &[])
            .expect("aux info sizes below the ceiling")
            .expect("subsample encryption carries a senc");
        assert_eq!(
            built.saiz.sample_info_sizes,
            vec![8 + 2 + 6, 8 + 2 + 18, 8 + 2],
            "IV + 2-byte count + 6 bytes per subsample"
        );
        assert_eq!(built.saiz.sample_count, 3);
        assert_eq!(built.saiz.default_sample_info_size, 0);
        let FragmentSenc::Plain(senc) = &built.senc else {
            panic!("single-key samples write the plain senc");
        };
        assert_eq!(
            senc.flags & SENC_FLAG_USE_SUBSAMPLE_ENCRYPTION,
            SENC_FLAG_USE_SUBSAMPLE_ENCRYPTION
        );

        // 1 + 2 + 6 * 42 == 255 fits the `u8` field and stays uniform.
        let entries = vec![entry(1, 42)];
        let at_the_ceiling = FragmentProtection {
            track_id: TrackId::new(1),
            entries: &entries,
            per_sample_iv_size: 1,
        };
        let built = build_cenc_fragment_boxes(&at_the_ceiling, &[])
            .expect("255 bytes is a legal sample_info_size")
            .expect("senc present");
        assert_eq!(built.saiz.default_sample_info_size, 255);
        assert!(built.saiz.sample_info_sizes.is_empty());

        // 2 + 2 + 6 * 42 == 256 needs the 16-bit form (version 1).
        let entries = vec![entry(2, 42), entry(2, 1)];
        let over_the_ceiling = FragmentProtection {
            track_id: TrackId::new(1),
            entries: &entries,
            per_sample_iv_size: 2,
        };
        let built = build_cenc_fragment_boxes(&over_the_ceiling, &[])
            .expect("256 bytes is written as a 16-bit saiz")
            .expect("senc present");
        assert_eq!(built.saiz.version, 1);
        assert_eq!(built.saiz.sample_info_sizes, vec![256, 2 + 2 + 6]);
        let mut bytes = vec![0u8; built.saiz.serialized_len()];
        let written = built.saiz.serialize_into(&mut bytes).expect("write");
        let back = crate::cenc::SampleAuxInfoSizesBox::parse_box(&bytes[..written]).expect("parse");
        assert_eq!(back, built.saiz);

        // Past 65535 the 32-bit form (version 2).
        let entries = vec![entry(8, 11_000)];
        let widest = FragmentProtection {
            track_id: TrackId::new(1),
            entries: &entries,
            per_sample_iv_size: 8,
        };
        let built = build_cenc_fragment_boxes(&widest, &[])
            .expect("a 32-bit saiz")
            .expect("senc present");
        assert_eq!(built.saiz.version, 2);
        assert_eq!(built.saiz.default_sample_info_size, 8 + 2 + 6 * 11_000);
    }

    fn options(sequence_number: u32) -> FragmentOptions<'static> {
        FragmentOptions {
            sequence_number,
            styp: None,
            events: &[],
            layout: None,
            position: 0,
        }
    }

    /// ISO/IEC 14496-12:2026 §8.8.7 `tf_flags` (0x030008 = duration-is-empty,
    /// default-base-is-moof, default-sample-duration-present) and §8.8.12
    /// `tfdt` version 1, written out field by field.
    #[test]
    fn a_fragment_of_one_empty_track_is_the_standards_bytes() {
        let parts = [TrackFragment::Empty(EmptyTrack::new(
            TrackId::new(2),
            90_000,
            1000,
        ))];
        let fragment = fragmented_segment_parts(&parts, &options(5)).unwrap();
        let expected: &[u8] = &[
            0, 0, 0, 72, b'm', b'o', b'o', b'f', //
            0, 0, 0, 16, b'm', b'f', b'h', b'd', 0, 0, 0, 0, 0, 0, 0, 5, //
            0, 0, 0, 48, b't', b'r', b'a', b'f', //
            0, 0, 0, 20, b't', b'f', b'h', b'd', 0, 0x03, 0x00, 0x08, 0, 0, 0, 2, 0, 0, 0x03,
            0xE8, //
            0, 0, 0, 20, b't', b'f', b'd', b't', 1, 0, 0, 0, 0, 0, 0, 0, 0, 0x01, 0x5F,
            0x90, //
            0, 0, 0, 8, b'm', b'd', b'a', b't',
        ];
        assert_eq!(fragment.bytes, expected);
        assert_eq!(fragment.moof_len, 72);
    }

    #[test]
    fn an_empty_track_keeps_its_place_and_the_samples_their_offsets() {
        let meta = SampleMeta {
            duration: 40,
            sync: true,
            ..SampleMeta::default()
        };
        let data = [SampleData {
            meta: &meta,
            data: b"abc",
        }];
        let sound = |at| TrackFragment::Empty(EmptyTrack::new(TrackId::new(2), at, 480));
        let picture = TrackFragment::Samples(FragmentTrack {
            track_id: TrackId::new(1),
            base_decode_time: 7,
            samples: &data,
            trex: TrexDefaults::default(),
        });
        for parts in [[picture, sound(9)], [sound(9), picture]] {
            let fragment = fragmented_segment_parts(&parts, &options(1)).unwrap();
            let moof_len = fragment.moof_len;
            let moof = MovieFragmentBox::parse_body_budgeted(
                &fragment.bytes[BOX_HEADER_MIN_SIZE..moof_len],
                &mut { crate::limits::TEST_LIMITS.max_zero_width_trun_samples },
            )
            .unwrap();
            let ids: Vec<_> = moof.traf.iter().map(|t| t.tfhd.track_id).collect();
            let want: Vec<_> = parts
                .iter()
                .map(|p| match p {
                    TrackFragment::Samples(t) => t.track_id,
                    TrackFragment::Empty(e) => e.track_id,
                })
                .collect();
            assert_eq!(ids, want);
            let with_samples = moof.traf.iter().find(|t| !t.trun.is_empty()).unwrap();
            assert_eq!(
                with_samples.trun[0].data_offset,
                Some(i32::try_from(moof_len + BOX_HEADER_MIN_SIZE).unwrap())
            );
            assert_eq!(&fragment.bytes[moof_len + BOX_HEADER_MIN_SIZE..], b"abc");
        }
    }

    #[test]
    fn an_empty_track_refuses_a_recorded_layout() {
        let layout = FragmentLayout::compact(&[]).unwrap();
        let parts = [TrackFragment::Empty(EmptyTrack::new(TrackId::new(1), 0, 1))];
        let options = FragmentOptions {
            layout: Some(&layout),
            ..options(1)
        };
        assert!(fragmented_segment_parts(&parts, &options).is_err());
    }
}
