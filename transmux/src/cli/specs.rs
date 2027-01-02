use super::*;

// ---------------------------------------------------------------------------
// DASH: one Representation per track, cut at the anchor's shared boundaries
// ---------------------------------------------------------------------------

/// One Representation's buffered samples and pending boundary instants.
pub(crate) struct DashTrack {
    spec: TrackSpec,
    pending: std::collections::VecDeque<Sample>,
    /// `(start, end)` boundary instants in this track's timescale.
    boundaries: std::collections::VecDeque<(u64, u64)>,
    /// Walks the track's samples as segments take them; its position is the
    /// track's elapsed decode time, from `base`.
    clock: MediaClock,
    next_segment: u32,
    /// Where this track's first sample sits on the shared timeline, in its
    /// timescale: its first segment starts there, whatever the anchor's grid.
    base: u64,
    opened: bool,
}

/// The DASH writer: a multi-track [`Segmenter`] decides the shared segment
/// boundaries (so every Representation stays aligned), while each track's
/// samples are buffered until its own range is decided, then written as its own
/// `chunk-stream{id}-{n}.m4s` — the shape the MPD's Representations address.
pub(crate) struct DashStream {
    specs: Vec<TrackSpec>,
    opts: Opts,
    segmenter: Segmenter,
    anchor: usize,
    anchor_scale: u64,
    anchor_buf: std::collections::VecDeque<Sample>,
    anchor_clock: MediaClock,
    /// Whether the Representations state their segments on a
    /// `SegmentTimeline` ([`Self::state_starts`]).
    timeline: bool,
    tracks: Vec<DashTrack>,
    log: SegmentSummaryLog,
    files: Vec<(String, Vec<u8>)>,
    /// A break reached the writer as an out-of-band output: the next segment
    /// opens a new presentation period.
    pending_boundary: bool,
}

/// An init segment that states the protection `specs` carry (`sinf`/`tenc`),
/// so protected samples passed through are signalled in the output; a spec
/// without protection leaves its track as built.
pub(crate) fn protect_init(mut init: Vec<u8>, specs: &[TrackSpec]) -> crate::Result<Vec<u8>> {
    for spec in specs {
        if let Some(protection) = &spec.protection {
            init = crate::cenc_segment::protect_init_segment(
                &init,
                spec.track_id,
                protection,
                &isobmff_limits(),
            )?;
        }
        if let Some(protection) = &spec.unrecognised_protection {
            init = crate::cenc_segment::carry_unrecognised_protection(
                &init,
                spec.track_id,
                protection,
                &isobmff_limits(),
            )?;
        }
    }
    Ok(init)
}

impl DashStream {
    pub(crate) fn new(
        specs: Vec<TrackSpec>,
        movie_timescale: Timescale,
        offsets: &[u64],
        opts: &Opts,
    ) -> CliResult<Self> {
        let target = Duration::from_secs(u64::from(opts.segment_duration.max(1)));
        let mut segmenter =
            Segmenter::new(specs.clone(), movie_timescale, target, pending_limits())?
                .without_one_behind();
        for (spec, base) in specs.iter().zip(offsets) {
            segmenter.set_start_decode_time(spec.track_id, *base)?;
        }
        let anchor = choose_anchor(specs.iter().map(|spec| &spec.config))?;
        let anchor_ts = specs[anchor].timescale;
        let mut files = Vec::with_capacity(specs.len());
        for spec in &specs {
            let init = protect_init(
                build_init_segment(core::slice::from_ref(spec), movie_timescale)?,
                core::slice::from_ref(spec),
            )?;
            files.push((format!("init-stream{}.m4s", spec.track_id.value()), init));
        }
        let segment = u64::from(opts.segment_duration.max(1));
        let beyond_tolerance = specs.iter().zip(offsets).any(|(spec, base)| {
            base.saturating_mul(100)
                > DASH_DEFAULT_TOLERANCE_PERCENT
                    .saturating_mul(segment)
                    .saturating_mul(u64::from(spec.timescale.get()))
        });
        let leads_anchor = specs.iter().zip(offsets).any(|(spec, base)| {
            u128::from(*base) * u128::from(anchor_ts.get())
                < u128::from(offsets[anchor]) * u128::from(spec.timescale.get())
        });
        let timeline = beyond_tolerance || leads_anchor;
        let tracks = specs
            .iter()
            .zip(offsets)
            .map(|(spec, base)| DashTrack {
                spec: spec.clone(),
                pending: std::collections::VecDeque::new(),
                boundaries: std::collections::VecDeque::new(),
                clock: clock_at(*base),
                next_segment: 0,
                base: *base,
                opened: false,
            })
            .collect();
        Ok(Self {
            specs,
            opts: opts.clone(),
            segmenter,
            anchor,
            anchor_scale: u64::from(anchor_ts.get()),
            anchor_buf: std::collections::VecDeque::new(),
            anchor_clock: clock_at(offsets[anchor]),
            timeline,
            tracks,
            log: SegmentSummaryLog::with_capacity(crate::segment_log::LogCapacity::Unbounded),
            files,
            pending_boundary: false,
        })
    }

    pub(crate) fn feed(&mut self, input: MuxInput) -> CliResult<()> {
        match input {
            MuxInput::Sample { track, sample } => {
                self.segmenter.feed(
                    MuxInput::Sample {
                        track,
                        sample: sample.clone(),
                    },
                    Instant::ZERO,
                )?;
                self.process_segments()?;
                if let Some(state) = self
                    .tracks
                    .iter_mut()
                    .find(|state| state.spec.track_id == track)
                {
                    state.pending.push_back(sample.clone());
                }
                if track == self.specs[self.anchor].track_id {
                    self.anchor_buf.push_back(sample);
                }
                self.drain_tracks(false)
            }
            MuxInput::Discontinuity { track } => {
                self.segmenter
                    .feed(MuxInput::Discontinuity { track }, Instant::ZERO)?;
                self.process_segments()
            }
            MuxInput::Flush => {
                self.finish_segmenter()?;
                self.finish_tracks()
            }
            MuxInput::Track(_) => Ok(()),
            MuxInput::TrackRemoved { .. } => {
                Err(crate::Error::TrackRemovalNotCarried { stage: "dash" }.into())
            }
        }
    }

    /// Put a track that had no sample when the output started at `offset`
    /// ticks after the origin, and state the Representations on a
    /// `SegmentTimeline` when that offset needs one.
    pub(crate) fn place_track(&mut self, track: TrackId, offset: u64) -> CliResult<()> {
        self.segmenter.set_start_decode_time(track, offset)?;
        let anchor_base = self.tracks[self.anchor].base;
        let segment = u64::from(self.opts.segment_duration.max(1));
        let anchor_scale = self.anchor_scale;
        let Some(state) = self
            .tracks
            .iter_mut()
            .find(|state| state.spec.track_id == track && !state.opened)
        else {
            return Ok(());
        };
        state.base = offset;
        state.clock = clock_at(offset);
        let scale = u64::from(state.spec.timescale.get());
        let beyond_tolerance = offset.saturating_mul(100)
            > DASH_DEFAULT_TOLERANCE_PERCENT
                .saturating_mul(segment)
                .saturating_mul(scale);
        let leads_anchor = u128::from(offset) * u128::from(anchor_scale)
            < u128::from(anchor_base) * u128::from(scale);
        self.timeline |= beyond_tolerance || leads_anchor;
        Ok(())
    }

    pub(crate) fn process_segments(&mut self) -> CliResult<()> {
        while let Some(output) = self.segmenter.poll() {
            match output {
                MuxOutput::Segment(segment) => self.boundary(&segment)?,
                // A segmenter whose break is out of band (LL-DASH chunks carry
                // their own `tfdt`) names it here instead of on the summary;
                // the next segment opens the new period.
                MuxOutput::Discontinuity { .. } => self.pending_boundary = true,
                _ => {}
            }
        }
        Ok(())
    }

    /// Translate one finished multi-track segment into per-track boundaries.
    pub(crate) fn boundary(&mut self, segment: &SegmentOut) -> CliResult<()> {
        let anchor_id = self.specs[self.anchor].track_id;
        let count = segment
            .tracks
            .iter()
            .find(|part| part.track == anchor_id)
            .map_or(0, |part| {
                usize::try_from(part.samples).unwrap_or(usize::MAX)
            });
        let prev_end = self.anchor_clock.position();
        for _ in 0..count {
            let sample = self
                .anchor_buf
                .pop_front()
                .ok_or(crate::Error::InvalidInput(
                    "dash: a segment names more anchor samples than were fed",
                ))?;
            self.anchor_clock.tick(&sample);
        }
        let end = self.anchor_clock.position();
        let broke = segment.summary.discontinuous || core::mem::take(&mut self.pending_boundary);
        for state in &mut self.tracks {
            let scale = u64::from(state.spec.timescale.get());
            let grid_start = prev_end.saturating_mul(scale) / self.anchor_scale;
            let end_ticks = end.saturating_mul(scale) / self.anchor_scale;
            let start = grid_start;
            if broke {
                self.log.push_boundary(PeriodBoundary {
                    sequence: segment.summary.sequence,
                    track: state.spec.track_id,
                    start,
                    timescale: state.spec.timescale.get(),
                });
            }
            state.boundaries.push_back((start, end_ticks));
        }
        Ok(())
    }

    pub(crate) fn drain_tracks(&mut self, final_input: bool) -> CliResult<()> {
        let timeline = self.timeline;
        let mut produced = Vec::new();
        for index in 0..self.tracks.len() {
            let mut parts = Vec::new();
            {
                let state = &mut self.tracks[index];
                while let Some(&(grid_start, end)) = state.boundaries.front() {
                    let last = final_input && state.boundaries.len() == 1;
                    if self.timeline && !state.opened && end <= state.base && !last {
                        state.boundaries.pop_front();
                        continue;
                    }
                    let decode_time = state.clock.position();
                    let Some(count) = plan_consume(state, end, last, final_input) else {
                        break;
                    };
                    if count == 0 {
                        state.boundaries.pop_front();
                        continue;
                    }
                    let samples: Vec<Sample> = state.pending.drain(0..count).collect();
                    let sequence = state.next_segment.saturating_add(1);
                    let bytes = build_media_segment(
                        sequence,
                        &[FragmentTrackData::new(
                            state.spec.track_id,
                            decode_time,
                            &samples,
                        )],
                    )?;
                    let actual = segment_ticks(&bytes)?.max(presentation_ticks(&samples)?);
                    let (start, duration) = match (timeline, last) {
                        (true, true) => (decode_time, actual),
                        (true, false) => (
                            decode_time,
                            state.clock.position().saturating_sub(decode_time).max(1),
                        ),
                        (false, true) => (
                            grid_start,
                            decode_time
                                .saturating_add(actual)
                                .saturating_sub(grid_start),
                        ),
                        (false, false) => (grid_start, end.saturating_sub(grid_start).max(1)),
                    };
                    let part = TrackPart {
                        track: state.spec.track_id,
                        start,
                        duration,
                        timescale: state.spec.timescale.get(),
                        bytes: bytes.len() as u64,
                        samples: u32::try_from(samples.len()).unwrap_or(u32::MAX),
                    };
                    let name =
                        format!("chunk-stream{}-{sequence}.m4s", state.spec.track_id.value());
                    parts.push((
                        part,
                        samples.first().is_some_and(|sample| sample.flags.is_sync),
                        name,
                        bytes,
                    ));
                    state.next_segment = sequence;
                    state.opened = true;
                    state.boundaries.pop_front();
                }
            }
            for (part, independent, name, bytes) in parts {
                self.log.push_part(&part, independent)?;
                produced.push((name, bytes));
            }
        }
        self.files.extend(produced);
        Ok(())
    }

    pub(crate) fn finish_segmenter(&mut self) -> CliResult<()> {
        self.segmenter.finish()?;
        self.process_segments()
    }

    pub(crate) fn finish_tracks(&mut self) -> CliResult<()> {
        self.drain_tracks(true)
    }

    pub(crate) fn take_files(&mut self) -> Vec<(String, Vec<u8>)> {
        core::mem::take(&mut self.files)
    }

    pub(crate) fn render(&self) -> CliResult<String> {
        if self.opts.low_latency {
            let segment = Duration::from_secs(u64::from(self.opts.segment_duration.max(1)));
            let mut packager = crate::ll_dash::LlDashPackager::new(
                segment,
                segment / LL_DASH_CHUNKS_PER_SEGMENT,
                LL_DASH_LATENCY_TARGET,
                DASH_MIN_BUFFER_TIME,
                availability_start_time_now(),
            )?;
            packager.base.dynamic = false;
            packager.base.availability_start_time = None;
            self.state_starts(&mut packager.base);
            if let Some(url) = &self.opts.utc_timing_url {
                packager =
                    packager.with_utc_timing(crate::ll_dash::UTCTIMING_HTTP_HEAD_2014, url.clone());
            }
            Ok(packager.render(&self.specs, &self.log)?)
        } else {
            if self.opts.utc_timing_url.is_some() {
                return Err(CliError::UtcTimingNeedsLl);
            }
            let mut packager = DashPackager::new(DASH_MIN_BUFFER_TIME);
            self.state_starts(&mut packager);
            Ok(packager.render(&self.specs, &self.log)?)
        }
    }

    /// A `$Number$` template with one `@duration` places segment `n` at
    /// `(n - startNumber) * @duration` on the Period's timeline, and may be off
    /// by `@tolerance` percent (default 50) of `@duration` (ISO/IEC
    /// 23009-1:2026 §7,
    /// `private/specs-verified/dash/23009-1-2026/07-combined-semantics.md`); a
    /// track that starts later than that is not stated truthfully, so the
    /// Representations state their segments on a `SegmentTimeline` (§5.3.9.6),
    /// whose `S@t` is exact, still addressed by number.
    pub(crate) fn state_starts(&self, packager: &mut DashPackager) {
        if !self.timeline {
            return;
        }
        packager.addressing = crate::dash::Addressing::Timeline;
        packager.media_template_time = packager.media_template.clone();
        packager.segments = self
            .specs
            .iter()
            .filter_map(|spec| {
                self.log
                    .track(spec.track_id)
                    .map(|summary| crate::dash::TrackSegments {
                        track_id: spec.track_id,
                        durations: summary.segment_durations().collect(),
                    })
            })
            .collect();
    }
}

fn clock_at(base: u64) -> MediaClock {
    let mut clock = MediaClock::new();
    clock.advance(base);
    clock
}

/// Consume the samples a boundary rule takes for one Representation, or `None`
/// while the track has not delivered enough samples to decide.
pub(crate) fn plan_consume(
    state: &mut DashTrack,
    end: u64,
    last: bool,
    final_input: bool,
) -> Option<usize> {
    let mut probe = state.clock;
    let mut count = 0usize;
    while count < state.pending.len() && probe.position() < end {
        probe.tick(&state.pending[count]);
        count += 1;
    }
    if final_input && last {
        count = state.pending.len();
    } else {
        if !final_input && probe.position() < end {
            return None;
        }
        if count == 0 {
            if let Some(sample) = state.pending.front() {
                probe.tick(sample);
                count = 1;
            } else if !final_input {
                return None;
            }
        }
    }
    state.clock = probe;
    Some(count)
}

// ---------------------------------------------------------------------------
// Input probing and the demux drivers
// ---------------------------------------------------------------------------
