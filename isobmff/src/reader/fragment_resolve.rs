use super::*;

impl Reader {
    pub(super) fn accept_moov(&mut self, range: ByteRange, bytes: &[u8]) -> Result<()> {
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
    pub(super) fn parse_moov(
        &self,
        source: &[u8],
        offset: u64,
        notes: &mut Vec<crate::box_support::Note>,
    ) -> Result<MovieBox> {
        let mut sink = crate::box_support::Notes::new(source, offset, self.tolerated(), notes);
        MovieBox::parse_notes(source, Some(&mut sink), &self.config.limits)
    }

    pub(super) fn movie_metadata(
        &self,
        movie: &MovieBox,
    ) -> Result<Option<crate::metadata::Metadata>> {
        movie.metadata(&self.config.limits)
    }

    /// Resolve the pending fragment's samples into [`Reader::ready`].
    ///
    /// A fragment with no `moof` yet (its body was never supplied because the
    /// input ended inside it) leaves [`Reader::ready`] empty. When a run does
    /// not resolve inside the `mdat` payloads located so far, `unresolved`
    /// decides whether that is the end of the fragment ([`Unresolved::Fail`])
    /// or a fragment still waiting for a later `mdat` ([`Unresolved::Keep`]).
    pub(super) fn finish_fragment(&mut self, unresolved: Unresolved) -> Result<()> {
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

    pub(super) fn clear_pending_fragment_meta(&mut self) {
        self.pending_prelude.clear();
    }

    /// Hold a fragment prelude box for the next fragment, within the caller's
    /// top-level box budget.
    pub(super) fn push_prelude(&mut self, entry: FragmentPrelude, range: ByteRange) {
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
    pub(super) fn accept_resolved(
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
    pub(super) fn fragment_data_origin(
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
    pub(super) fn resolve_fragment(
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
    pub(super) fn next_fragment_step(&mut self) -> Option<FragmentStep> {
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

    pub(super) fn at_end(&self, offset: u64) -> bool {
        self.config.total_len.is_none_or(|total| offset >= total)
    }

    /// Whether a sample of this file addresses bytes past the end of the
    /// input. A sample of another file (an external data reference) is not
    /// this file's bytes and is never judged against its length.
    pub(super) fn lies_outside_file(total_len: Option<u64>, sample: &SampleRef) -> bool {
        sample.location == SampleLocation::ThisFile
            && total_len
                .is_some_and(|total| sample.offset.saturating_add(u64::from(sample.size)) > total)
    }

    pub(super) fn next_sample(&mut self) -> Result<Option<SampleRef>> {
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
