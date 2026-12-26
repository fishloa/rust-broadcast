use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
enum SeenSidx {
    New,
    Known,
    Unknown,
}

fn remember_seen(
    seen: &mut BTreeMap<u64, u32>,
    value: u64,
    max: usize,
    high: Option<&mut Option<u64>>,
) -> SeenSidx {
    if max == 0 {
        return SeenSidx::Unknown;
    }
    let known = seen.contains_key(&value);
    if !known
        && high
            .as_deref()
            .is_some_and(|high| high.is_some_and(|high| value < high))
    {
        return SeenSidx::Unknown;
    }
    if !known && seen.len() >= max {
        seen.pop_first();
    }
    let entry = seen.entry(value).or_insert(0);
    *entry = entry.saturating_add(1);
    if let Some(high) = high
        && high.is_none_or(|high| value > high)
    {
        *high = Some(value);
    }
    if known {
        SeenSidx::Known
    } else {
        SeenSidx::New
    }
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
            warnings: VecDeque::new(),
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
            seen_sidx_times: BTreeMap::new(),
            seen_sidx_offsets: BTreeMap::new(),
            sidx_offset_high: None,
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
    /// byte. A unit that ended on a box boundary produces no step. The `mdat`
    /// boxes [`Self::plan`] lists for a rewrite are, for a fragmented movie,
    /// those of the units not yet ended.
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
                    moof_offset: ready.moof_offset,
                    prelude: ready.prelude,
                    samples,
                    next: emitted.min(kept),
                    emitted: ready.emitted,
                });
            } else {
                self.last_fragment = Some((ready.moof_offset, samples));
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
                    .or_else(|| self.ready.as_ref().map(|ready| ready.moof_offset))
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
        if self.is_fragmented() == Some(true) {
            self.mdats.clear();
        }
        self.pending = None;
        self.pos = unit_end;
        self.highest_requested = unit_end;
        self.done = false;
        Ok(())
    }

    /// Recompute each track's running decode time and sample count from the
    /// samples that survive a cut, so a following fragment without `tfdt`
    /// continues from the last kept sample rather than from a dropped one.
    pub(super) fn retime_after_cut(&mut self, samples: &[SampleRef], unit_end: u64) -> Result<()> {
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
    pub(super) fn warn(&mut self, warning: Warning) {
        self.warnings.push_back(warning);
    }

    /// The next report to publish, refused by the caller's
    /// [`DamagePolicy`](broadcast_core::damage::DamagePolicy) when it says so.
    ///
    /// A report that already speaks the shared vocabulary (a sample-table
    /// defect) is published first; a walk fault converts from its typed
    /// [`Warning`].
    pub(super) fn next_damage(&mut self) -> Result<Option<broadcast_core::damage::Damage>> {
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
    pub(super) fn report_table_defects(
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
                damage = damage.with_byte_range(crate::reader::helpers::to_core_range(range));
            }
            if dropped > 0 {
                damage = damage.with_ordinal(dropped);
            }
            self.reports.push_back(damage);
        }
    }

    /// Turn the tolerant walk's notes into the faults a best-effort read
    /// reports.
    pub(super) fn report_notes(&mut self, notes: Vec<crate::box_support::Note>) {
        if !self.tolerated() {
            return;
        }
        for note in notes {
            if let crate::box_support::Note::OverCap {
                box_type,
                offset,
                skipped,
            } = note
            {
                self.reports.push_back(over_cap(box_type, offset, skipped));
                continue;
            }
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
                crate::box_support::Note::OverCap { .. } => continue,
            });
        }
    }

    /// Report a truncated final `mdat` once per file: the box header and a
    /// sample that runs past the input describe the same fault.
    pub(super) fn warn_truncated_mdat(&mut self, offset: u64) {
        if self.mdat_truncation_reported {
            return;
        }
        self.mdat_truncation_reported = true;
        self.warn(Warning::TruncatedMdat { offset });
    }

    /// Report a cut fragment once: the truncated `mdat` header and a run that
    /// leaves its payload describe the same fault.
    pub(super) fn warn_truncated_fragment(&mut self, offset: u64) {
        if self.fragment_truncation_reported {
            return;
        }
        self.fragment_truncation_reported = true;
        self.warn(Warning::TruncatedFragment { offset });
    }

    pub(super) fn finish_step(&mut self) -> Result<Step<'_>> {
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
    pub(super) fn report_stalled_tracks(&mut self) -> Result<()> {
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

    pub(super) fn take_warning(&mut self) -> Option<Warning> {
        self.warnings.pop_front()
    }

    pub(super) fn next_warning(&mut self) -> Option<Warning> {
        if self.ready.is_some() {
            return None;
        }
        self.deferred_warning.take().or_else(|| self.take_warning())
    }

    pub(super) fn tolerated(&self) -> bool {
        self.config.mode == Mode::Permissive
    }

    pub(super) fn seek_fragmented(&mut self, track: TrackId, decode_time: u64) -> Result<()> {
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
    pub(super) fn follow(&mut self, request: SeekRequest, entry: IndexEntry) -> Result<()> {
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
    pub(super) fn indexed_target(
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

    pub(super) fn seek_phase_scanning(&self) -> bool {
        self.seek
            .is_some_and(|request| matches!(request.phase, SeekPhase::Scanning))
    }

    /// Fall back to the trailing `mfra`: needs the file length and a source
    /// that can read backwards. Without one the seek lands on the last
    /// reference of the last index seen, or is [`Error::NoIndex`] when none
    /// was. `true` when the walk was moved, `false` when `mfra` bytes are
    /// pending.
    pub(super) fn seek_via_mfra(&mut self, request: SeekRequest) -> Result<bool> {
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
    pub(super) fn no_mfra(&mut self, request: SeekRequest) -> Result<()> {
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
    pub(super) fn reposition(&mut self, offset: u64) -> Result<()> {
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
    pub(super) fn skip_faulty(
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

    pub(super) fn accept_subsegment(&mut self, range: ByteRange, bytes: &[u8]) -> Result<()> {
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

    fn remember_carried_sidx(
        &mut self,
        index: &SegmentIndexBox,
        range: ByteRange,
        bytes: &[u8],
        carried: OpaqueBox,
    ) {
        let repeated_by_bytes = self
            .index
            .per_fragment_index
            .iter()
            .any(|slot| slot.first().is_some_and(|first| first.data == carried.data));
        let max = self.config.limits.max_remembered_indexes;
        let offset_seen = remember_seen(
            &mut self.seen_sidx_offsets,
            range.offset(),
            max,
            Some(&mut self.sidx_offset_high),
        );
        let time_seen = remember_seen(
            &mut self.seen_sidx_times,
            index.earliest_presentation_time,
            max,
            None,
        );
        let repeated =
            offset_seen != SeenSidx::New || time_seen != SeenSidx::New || repeated_by_bytes;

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
    }

    fn carried_sidx(bytes: &[u8]) -> OpaqueBox {
        OpaqueBox::new(
            *b"sidx",
            bytes
                .get(crate::box_types::BOX_HEADER_MIN_SIZE..)
                .unwrap_or_default()
                .to_vec(),
        )
    }

    fn segment_index_form(
        index: &SegmentIndexBox,
        timescale: Timescale,
    ) -> crate::frag_layout::SegmentIndexForm {
        crate::frag_layout::SegmentIndexForm {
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
        }
    }

    pub(super) fn accept_index(&mut self, range: ByteRange, bytes: &[u8]) -> Result<()> {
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
        let carried = Self::carried_sidx(bytes);
        self.remember_carried_sidx(&index, range, bytes, carried.clone());
        self.sidx_count = self.sidx_count.saturating_add(1);
        self.first_sidx = Some(carried);
        if self.index.sidx.is_none() {
            self.index.sidx = Some(Self::segment_index_form(&index, timescale));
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

    pub(super) fn accept_mfra_trailer(&mut self, bytes: &[u8]) -> Result<()> {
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
    pub(super) fn accept_mfra_form(&mut self, range: ByteRange, bytes: &[u8]) -> Result<()> {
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
    pub(super) fn tfra_entries(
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

    pub(super) fn accept_mfra(&mut self, range: ByteRange, bytes: &[u8]) -> Result<()> {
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

#[cfg(test)]
mod repeated_sidx_tests {
    use super::*;

    #[test]
    fn a_repeated_sidx_is_counted_once_in_the_carried_index() {
        let file = test_fixtures::read("dash/ondemand-sidx/v_dashinit.mp4");
        let sidx = crate::box_types::BoxIter::new(&file)
            .find_map(|item| item.ok().filter(|item| item.four_cc() == *b"sidx"))
            .expect("a real sidx box");
        let bytes = sidx.bytes.to_vec();
        let mut reader = Reader::new(ReaderConfig::new(crate::limits::TEST_LIMITS));
        let range = ByteRange::new(0, bytes.len() as u64);
        reader.accept_index(range, &bytes).expect("first index");
        reader.accept_index(range, &bytes).expect("repeated index");
        assert_eq!(reader.sidx_count, 2);
        assert_eq!(reader.seen_sidx_offsets.get(&0), Some(&2));
        assert_eq!(reader.seen_sidx_times.len(), 1);
        assert!(
            reader.index.per_fragment_index.is_empty(),
            "a repeated index does not open another carried slot"
        );
        assert!(
            reader
                .first_sidx
                .as_ref()
                .is_some_and(|carried| carried.data == bytes[BOX_HEADER_MIN_SIZE..]),
            "the last carried index is remembered"
        );
    }

    fn sidx_bytes(reference_id: u32, timescale: u32, time: u32) -> Vec<u8> {
        let mut body = Vec::new();
        body.extend_from_slice(&reference_id.to_be_bytes());
        body.extend_from_slice(&timescale.to_be_bytes());
        body.extend_from_slice(&time.to_be_bytes());
        body.extend_from_slice(&0u32.to_be_bytes());
        body.extend_from_slice(&0u16.to_be_bytes());
        body.extend_from_slice(&0u16.to_be_bytes());
        let mut inner = vec![0u8; 4];
        inner.extend_from_slice(&body);
        let mut out = u32::try_from(BOX_HEADER_MIN_SIZE + inner.len())
            .expect("size")
            .to_be_bytes()
            .to_vec();
        out.extend_from_slice(b"sidx");
        out.extend_from_slice(&inner);
        out
    }

    #[test]
    fn seeking_back_past_the_seen_window_does_not_report_a_new_index() {
        let limits = crate::limits::TEST_LIMITS.with_max_remembered_indexes(2);
        let mut reader = Reader::new(ReaderConfig::new(limits));
        for index in 0..8u32 {
            let bytes = sidx_bytes(1, 1_000, index);
            let range = ByteRange::new(u64::from(index) * 32, bytes.len() as u64);
            reader.accept_index(range, &bytes).expect("index");
        }
        let bytes = sidx_bytes(1, 1_000, 0);
        reader.warnings.clear();
        reader
            .accept_index(ByteRange::new(0, bytes.len() as u64), &bytes)
            .expect("re-read index");
        assert!(
            reader.warnings.iter().all(|warning| !matches!(
                warning,
                Warning::CarryBudgetExceeded { box_type, .. } if *box_type == *b"sidx"
            )),
            "a seek back must not spend the carried-index budget again"
        );
    }

    fn carry_probe(boxes: &[(u32, u32, u32)]) -> Reader {
        let mut reader = Reader::new(ReaderConfig::new(crate::limits::TEST_LIMITS));
        for (index, (reference_id, timescale, time)) in boxes.iter().enumerate() {
            let bytes = sidx_bytes(*reference_id, *timescale, *time);
            let range = ByteRange::new(
                u64::try_from(index + 1).expect("index") * 32,
                bytes.len() as u64,
            );
            reader.accept_index(range, &bytes).expect("index");
        }
        reader
    }

    #[test]
    fn a_lower_presentation_time_with_a_new_offset_is_not_a_repeat() {
        let reader = carry_probe(&[
            (1, 1_000, 1_000),
            (1, 1_000, 500),
            (1, 1_000, 3_000),
            (1, 1_000, 1_500),
        ]);
        assert_eq!(reader.index.per_fragment_index.len(), 3);
    }

    #[test]
    fn muxed_tracks_keep_indexes_in_their_own_timescales() {
        let reader = carry_probe(&[
            (1, 90_000, 90_000),
            (2, 48_000, 48_000),
            (1, 90_000, 180_000),
            (2, 48_000, 96_000),
        ]);
        assert_eq!(reader.index.per_fragment_index.len(), 3);
    }
}
