use super::*;

/// One CMAF-HLS segment as its playlist needs it: the duration measured out of
/// the produced bytes, and whether the segmenter cut it after a timeline break.
pub(crate) struct MeasuredSegment {
    pub(crate) secs: f64,
    pub(crate) discontinuous: bool,
}

pub(crate) enum Kind {
    Cmaf(Box<CmafMuxStage>),
    Ts(Box<TsMuxStage>),
    Hls {
        segmenter: Segmenter,
        measured: Vec<MeasuredSegment>,
    },
    TsHls(Box<StreamingTsHlsSegmenter>),
    Dash(Box<DashStream>),
    Progressive(Box<ProgressiveMuxStage>),
    Mkv(Box<MkvMuxStage>),
    Flv(Box<FlvMuxStage>),
    Smooth(Box<SmoothStream>),
    LlHls(Box<LlHlsStream>),
}

/// The Smooth Streaming writer: [`SmoothSegmenter`] cuts each stream's
/// fragments. A fragment is written under a provisional name as it arrives and
/// moved, once the input has ended and the quality levels' bitrates are known,
/// to the path the manifest's `Url` pattern names for it
/// (`QualityLevels(<bitrate>)/Fragments(<name>=<start time>)`, MS-SSTR
/// §2.2.2.4); the manifest is rendered from the summaries at the same point.
pub(crate) struct SmoothStream {
    segmenter: SmoothSegmenter,
    log: SegmentSummaryLog,
    names: Vec<(TrackId, String)>,
    staged: Vec<StagedFragment>,
}

pub(crate) struct StagedFragment {
    track: TrackId,
    start: u64,
    staged_name: String,
}

impl SmoothStream {
    pub(crate) fn new(
        specs: &[TrackSpec],
        origin: TimelineOrigin,
        segment_duration: u32,
    ) -> CliResult<Self> {
        let names = SmoothPackager
            .stream_names(specs)?
            .into_iter()
            .zip(specs)
            .map(|(name, spec)| (spec.track_id, name))
            .collect();
        let segmenter = SmoothSegmenter::new(
            specs.to_vec(),
            SmoothOrigin::new(origin.ticks().0, origin.ticks().1),
            Duration::from_secs(u64::from(segment_duration.max(1))),
            pending_limits(),
        )?;
        Ok(Self {
            segmenter,
            log: SegmentSummaryLog::with_capacity(crate::segment_log::LogCapacity::Unbounded),
            names,
            staged: Vec::new(),
        })
    }

    pub(crate) fn stream_name(&self, track: TrackId) -> CliResult<&str> {
        self.names
            .iter()
            .find(|(candidate, _)| *candidate == track)
            .map(|(_, name)| name.as_str())
            .ok_or(CliError::Transmux(crate::Error::UnannouncedTrack { track }))
    }

    pub(crate) fn stage(&mut self, segment: &SegmentOut, emit: &mut dyn Emit) -> CliResult<()> {
        let track = segment.summary.track;
        let start = segment.summary.start;
        let staged_name = format!(
            "{}-{}.fragment",
            self.stream_name(track)?,
            segment.summary.sequence
        );
        emit.side(&staged_name, &segment.bytes)?;
        self.staged.push(StagedFragment {
            track,
            start,
            staged_name,
        });
        self.log.push(segment)?;
        Ok(())
    }

    pub(crate) fn place_fragments(
        &self,
        specs: &[TrackSpec],
        emit: &mut dyn Emit,
    ) -> CliResult<()> {
        let qualities = SmoothPackager.stream_quality_levels(specs, &self.log)?;
        for fragment in &self.staged {
            let index = specs
                .iter()
                .position(|spec| spec.track_id == fragment.track)
                .ok_or(CliError::Transmux(crate::Error::UnannouncedTrack {
                    track: fragment.track,
                }))?;
            let quality =
                qualities
                    .get(index)
                    .ok_or(CliError::Transmux(crate::Error::InvalidInput(
                        "smooth: a track has no quality level",
                    )))?;
            let path = broadcast_smooth::FragmentUrlPattern::new(self.stream_name(fragment.track)?)
                .map_err(|_| {
                    CliError::Transmux(crate::Error::InvalidInput(
                        "smooth: a stream name is not a URI-safe track name",
                    ))
                })?
                .expand(quality, fragment.start);
            emit.rename_side(&fragment.staged_name, &path)?;
        }
        Ok(())
    }
}

/// The LL-HLS writer: [`LlHlsSegmenter`] cuts parts and segments, written
/// beside the playlist as `seg<N>.<P>.m4s` and `seg<N>.m4s`; the playlist is
/// rendered once the input has ended.
pub(crate) struct LlHlsStream {
    segmenter: LlHlsSegmenter,
    open_parts: Vec<broadcast_hls::PartSpec>,
    segments: Vec<broadcast_hls::MediaSegment>,
}

/// Content keys for `--decrypt`. Without the `cenc` feature the CLI has no
/// `--decrypt` flag, so this is an uninhabited `Option` and the parameter
/// threads through unused (`CliStream::start` ignores it).
#[cfg(feature = "cenc")]
pub(crate) type DecryptKeys = Option<crate::cenc_decrypt::KeyMap>;
#[cfg(not(feature = "cenc"))]
pub(crate) type DecryptKeys = Option<core::convert::Infallible>;

pub(crate) struct CliStream {
    kind: Kind,
    lengths: crate::mux_stage::SampleLengthStage,
    interleave: InterleaveStage,
    /// Present when the input's earliest decode time is negative (B-frame
    /// lead-in): no output states a negative decode time, so every track
    /// shifts by the same amount and the earliest starts at zero.
    rebase: Option<RebaseStage>,
    specs: Vec<TrackSpec>,
    opts: Opts,
    origin: TimelineOrigin,
    /// Tracks that had no timed sample when the output started: each is placed
    /// at its real offset from `origin` when its first one arrives.
    unplaced: Vec<TrackId>,
    /// The `--decrypt` stage, standing between the demux events and the
    /// interleave/mux path. `None` when the caller did not ask to decrypt.
    #[cfg(feature = "cenc")]
    decrypt: Option<crate::cenc_decrypt::CencDecryptStage>,
}

pub(crate) fn announce_tracks<S>(stage: &mut S, specs: &[TrackSpec]) -> CliResult<()>
where
    S: for<'a> Stage<In<'a> = MuxInput>,
    S::Error: Into<CliError>,
{
    for spec in specs {
        stage
            .feed(MuxInput::Track(Box::new(spec.clone())), Instant::ZERO)
            .map_err(Into::into)?;
    }
    Ok(())
}

pub(crate) fn place_starts<E: Into<CliError>>(
    specs: &[TrackSpec],
    offsets: &[u64],
    mut set: impl FnMut(TrackId, u64) -> Result<(), E>,
) -> CliResult<()> {
    for (spec, base) in specs.iter().zip(offsets) {
        set(spec.track_id, *base).map_err(Into::into)?;
    }
    Ok(())
}

pub(crate) fn emit_hls_init(
    emit: &mut dyn Emit,
    bytes: Vec<u8>,
    specs: &[TrackSpec],
) -> CliResult<()> {
    emit.side(HLS_INIT_FILE, &protect_init(bytes, specs)?)
}

#[cfg(feature = "cenc")]
pub(crate) fn decrypt_stage(
    keys: crate::cenc_decrypt::KeyMap,
    specs: Vec<TrackSpec>,
) -> CliResult<(crate::cenc_decrypt::CencDecryptStage, Vec<TrackSpec>)> {
    let mut stage =
        crate::cenc_decrypt::CencDecryptStage::new(keys, isobmff_limits().max_need_bytes());
    announce_tracks(&mut stage, &specs)?;
    let clear = specs
        .into_iter()
        .map(|mut spec| {
            spec.protection = None;
            spec
        })
        .collect();
    Ok((stage, clear))
}

impl CliStream {
    pub(crate) fn start(
        specs: Vec<TrackSpec>,
        movie_timescale: Timescale,
        starts: &TrackStarts,
        opts: &Opts,
        emit: &mut dyn Emit,
        plan: Option<isobmff::plan::OwnedPlan>,
        keys: DecryptKeys,
    ) -> CliResult<Self> {
        let specs = apply_identity(&specs, &opts.data_identity)?;
        #[cfg(feature = "cenc")]
        let (decrypt, specs) = match keys {
            Some(keys) => {
                let (stage, specs) = decrypt_stage(keys, specs)?;
                (Some(stage), specs)
            }
            None => (None, specs),
        };
        #[cfg(not(feature = "cenc"))]
        let _ = keys;
        #[cfg(not(feature = "cenc"))]
        let specs = specs;
        let offsets = starts.offsets(&specs);
        let kind = match opts.format {
            OutputFormat::Cmaf => {
                let target = Duration::from_secs(u64::from(opts.segment_duration.max(1)));
                let cut = match choose_anchor(specs.iter().map(|spec| &spec.config)) {
                    Ok(index) => FragmentCut::AnchorKeyframe {
                        track: specs[index].track_id,
                        target,
                    },
                    Err(_) => FragmentCut::OnFlush,
                };
                let mut stage = CmafMuxStage::new(movie_timescale, cut, 1, isobmff_limits());
                announce_tracks(&mut stage, &specs)?;
                Kind::Cmaf(Box::new(stage))
            }
            OutputFormat::Ts => {
                let mut stage = TsMuxStage::new(
                    Some(DEFAULT_PSI_INTERVAL),
                    TS_MUX_HELD_LIMIT_BYTES,
                    ts_hls_timings().max_pcr_fill,
                );
                announce_tracks(&mut stage, &specs)?;
                Kind::Ts(Box::new(stage))
            }
            OutputFormat::Hls => {
                let target = Duration::from_secs(u64::from(opts.segment_duration.max(1)));
                let mut segmenter =
                    Segmenter::new(specs.clone(), movie_timescale, target, pending_limits())?;
                place_starts(&specs, &offsets, |track, base| {
                    segmenter.set_start_decode_time(track, base)
                })?;
                emit_hls_init(emit, segmenter.init_segment()?, &specs)?;
                Kind::Hls {
                    segmenter,
                    measured: Vec::new(),
                }
            }
            OutputFormat::TsHls => {
                let mut segmenter = StreamingTsHlsSegmenter::new(
                    specs.clone(),
                    core::time::Duration::from_secs(u64::from(opts.segment_duration)),
                    usize::MAX,
                    pending_limits(),
                    ts_hls_timings(),
                )?;
                place_starts(&specs, &offsets, |track, base| {
                    segmenter.set_start_decode_time(track, base)
                })?;
                Kind::TsHls(Box::new(segmenter))
            }
            OutputFormat::Dash => Kind::Dash(Box::new(DashStream::new(
                specs.clone(),
                movie_timescale,
                &offsets,
                opts,
            )?)),
            OutputFormat::Mkv => {
                let mut stage = MkvMuxStage::new(MKV_CLUSTER_SPAN);
                announce_tracks(&mut stage, &specs)?;
                Kind::Mkv(Box::new(stage))
            }
            OutputFormat::Flv => {
                let mut stage = FlvMuxStage::new();
                announce_tracks(&mut stage, &specs)?;
                Kind::Flv(Box::new(stage))
            }
            OutputFormat::Smooth => Kind::Smooth(Box::new(SmoothStream::new(
                &specs,
                starts.origin(&specs),
                opts.segment_duration,
            )?)),
            OutputFormat::LlHls => {
                let target = Duration::from_secs(u64::from(opts.segment_duration.max(1)));
                let part_target = LL_HLS_PART_TARGET.min(target);
                let mut segmenter = LlHlsSegmenter::with_part_target(
                    specs.clone(),
                    movie_timescale,
                    target,
                    part_target,
                    pending_limits(),
                )?;
                place_starts(&specs, &offsets, |track, base| {
                    segmenter.set_start_decode_time(track, base)
                })?;
                emit_hls_init(emit, segmenter.init_segment()?, &specs)?;
                Kind::LlHls(Box::new(LlHlsStream {
                    segmenter,
                    open_parts: Vec::new(),
                    segments: Vec::new(),
                }))
            }
            OutputFormat::Progressive => {
                let plan = plan.ok_or(crate::Error::ProgressiveNeedsReplayableInput)?;
                let layout = isobmff::writer::Layout::new(
                    true,
                    isobmff::writer::Interleave::ByDuration {
                        millis: PROGRESSIVE_INTERLEAVE_MILLIS,
                    },
                    isobmff::writer::Sink::Seekable,
                );
                let movie = isobmff::writer::MovieHeader::new(movie_timescale);
                let mut stage = ProgressiveMuxStage::new(plan, layout, movie, isobmff_limits());
                announce_tracks(&mut stage, &specs)?;
                Kind::Progressive(Box::new(stage))
            }
        };
        let mut lengths = crate::mux_stage::SampleLengthStage::new();
        announce_tracks(&mut lengths, &specs)?;
        let mut interleave = InterleaveStage::new(
            interleave_limits(),
            if matches!(opts.format, OutputFormat::Hls | OutputFormat::LlHls) {
                InterleaveOrder::SortedWithinTrack
            } else {
                InterleaveOrder::Arrival
            },
        );
        while let Some(input) = lengths.poll() {
            interleave.feed(input, Instant::ZERO)?;
        }
        while interleave.poll().is_some() {}
        let origin = starts.origin(&specs);
        let rebase =
            (origin.ticks().0 < 0 && opts.format != OutputFormat::Progressive).then(|| {
                let mut origins = RebaseOrigin::new();
                for spec in &specs {
                    origins.set(spec.track_id, origin.in_timescale(spec.timescale));
                }
                RebaseStage::with_origin(origins)
            });
        let unplaced = specs
            .iter()
            .map(|spec| spec.track_id)
            .filter(|track| starts.first(*track).is_none())
            .collect();
        Ok(Self {
            kind,
            lengths,
            interleave,
            rebase,
            specs,
            opts: opts.clone(),
            origin,
            unplaced,
            #[cfg(feature = "cenc")]
            decrypt,
        })
    }

    pub(crate) fn event(&mut self, event: DemuxEvent, emit: &mut dyn Emit) -> CliResult<()> {
        match event {
            DemuxEvent::Sample { track_id, sample } => self.sample(track_id, sample, emit),
            DemuxEvent::TrackAdded(spec) | DemuxEvent::TrackUpdated(spec) => self.announce(spec),
            DemuxEvent::Discontinuity { track, .. } => self.discontinuity(track, emit),
            _ => Ok(()),
        }
    }

    /// Forward a timeline break to the output stage, which states it in that
    /// output's own format: an HLS playlist's `#EXT-X-DISCONTINUITY`, a TS
    /// packet's `discontinuity_indicator`, a new CMAF fragment, a DASH Period,
    /// or a progressive file whose sample timeline continues across it. No
    /// output refuses the mark.
    ///
    /// Everything held for decode-order interleaving is released first: the
    /// break lies after every sample the demux already produced, so those must
    /// reach the stage before the mark or the segmenter would flag a cut that
    /// ends before the break.
    pub(crate) fn discontinuity(
        &mut self,
        track: Option<TrackId>,
        emit: &mut dyn Emit,
    ) -> CliResult<()> {
        #[cfg(feature = "cenc")]
        if self.decrypt.is_some() {
            self.drain_decrypt(None)?;
        }
        self.feed_lengths(MuxInput::Discontinuity { track })?;
        self.drain_order(emit)
    }

    /// Feed a track's changed `tenc` (or any other spec update) to the decrypt
    /// stage, whose held samples then become decipherable. A track the caller
    /// filtered out is dropped for the same reason [`Self::sample`] drops its
    /// samples: the muxers never see that track either.
    #[cfg(feature = "cenc")]
    pub(crate) fn announce(&mut self, spec: TrackSpec) -> CliResult<()> {
        let Some(stage) = self.decrypt.as_mut() else {
            return Ok(());
        };
        if !self.specs.iter().any(|kept| kept.track_id == spec.track_id) {
            return Ok(());
        }
        stage.feed(MuxInput::Track(Box::new(spec)), Instant::ZERO)?;
        self.drain_decrypt(None)
    }

    #[cfg(not(feature = "cenc"))]
    pub(crate) fn announce(&mut self, _spec: TrackSpec) -> CliResult<()> {
        Ok(())
    }

    /// Place a track that had no timed sample when the output started at its
    /// real offset from the origin the other tracks established, in the
    /// output's own terms. A sample that precedes the origin cannot be placed
    /// before it: the track starts at the origin and the shift is reported.
    pub(crate) fn place_late_track(&mut self, track: TrackId, sample: &Sample) -> CliResult<()> {
        let Some(at) = self.unplaced.iter().position(|unplaced| *unplaced == track) else {
            return Ok(());
        };
        let Some(dts) = sample.timing.and_then(|timing| timing.dts()) else {
            return Ok(());
        };
        self.unplaced.swap_remove(at);
        let Some(spec) = self.specs.iter().find(|spec| spec.track_id == track) else {
            return Ok(());
        };
        let ahead = dts.saturating_sub(self.origin.in_timescale(spec.timescale));
        let offset = u64::try_from(ahead).unwrap_or(0);
        if ahead < 0 {
            eprintln!(
                "warning: track {} first appeared {} ticks before the output's origin and starts at the origin",
                track.value(),
                ahead.unsigned_abs()
            );
        }
        match &mut self.kind {
            Kind::Hls { segmenter, .. } => segmenter.set_start_decode_time(track, offset)?,
            Kind::TsHls(segmenter) => segmenter.set_start_decode_time(track, offset)?,
            Kind::LlHls(stream) => stream.segmenter.set_start_decode_time(track, offset)?,
            Kind::Dash(stage) => stage.place_track(track, offset)?,
            _ => {}
        }
        Ok(())
    }

    pub(crate) fn sample(
        &mut self,
        track: TrackId,
        sample: Sample,
        emit: &mut dyn Emit,
    ) -> CliResult<()> {
        self.place_late_track(track, &sample)?;
        #[cfg(feature = "cenc")]
        if let Some(stage) = self.decrypt.as_mut() {
            if !self.specs.iter().any(|kept| kept.track_id == track) {
                return Ok(());
            }
            stage.feed(MuxInput::Sample { track, sample }, Instant::ZERO)?;
            return self.drain_decrypt(Some(emit));
        }
        self.interleave_sample(track, sample)?;
        self.drain_order(emit)
    }

    fn feed_lengths(&mut self, input: MuxInput) -> CliResult<()> {
        self.lengths.feed(input, Instant::ZERO)?;
        while let Some(input) = self.lengths.poll() {
            self.interleave.feed(input, Instant::ZERO)?;
        }
        Ok(())
    }

    pub(crate) fn interleave_sample(&mut self, track: TrackId, sample: Sample) -> CliResult<()> {
        if !self.specs.iter().any(|kept| kept.track_id == track) {
            return Ok(());
        }
        self.feed_lengths(MuxInput::Sample { track, sample })
    }

    /// Collect the decrypt stage's output and interleave the samples it
    /// released (a late `tenc` can release a whole held run at once).
    #[cfg(feature = "cenc")]
    pub(crate) fn drain_decrypt(&mut self, mut emit: Option<&mut dyn Emit>) -> CliResult<()> {
        loop {
            let Some(output) = self.decrypt.as_mut().and_then(|stage| stage.poll()) else {
                break;
            };
            if let MuxInput::Sample { track, sample } = output {
                self.interleave_sample(track, sample)?;
            }
        }
        match emit.as_mut() {
            Some(emit) => self.drain_order(*emit),
            None => Ok(()),
        }
    }

    pub(crate) fn drain_order(&mut self, emit: &mut dyn Emit) -> CliResult<()> {
        while let Some(output) = self.interleave.poll() {
            self.input(output)?;
            self.pump(emit)?;
        }
        Ok(())
    }

    /// Feed one input a caller's transform produced (see
    /// `run_seekable_with`): samples interleave by decode time exactly as a
    /// demuxer's do, and a track re-announcement reaches the mux stage only
    /// when it differs from the track set the stage was built with.
    pub(crate) fn transformed(&mut self, input: MuxInput, emit: &mut dyn Emit) -> CliResult<()> {
        match input {
            MuxInput::Sample { track, sample } => {
                self.interleave_sample(track, sample)?;
                self.drain_order(emit)
            }
            MuxInput::Track(spec) => {
                if self.specs.contains(&spec) {
                    return Ok(());
                }
                self.feed_lengths(MuxInput::Track(spec))?;
                self.drain_order(emit)
            }
            other => {
                self.feed_lengths(other)?;
                self.drain_order(emit)
            }
        }
    }

    pub(crate) fn input(&mut self, input: MuxInput) -> CliResult<()> {
        let Some(rebase) = self.rebase.as_mut() else {
            return self.mux_input(input);
        };
        rebase.feed(input, Instant::ZERO)?;
        let mut shifted = Vec::new();
        while let Some(output) = rebase.poll() {
            shifted.push(output);
        }
        for output in shifted {
            self.mux_input(output)?;
        }
        Ok(())
    }

    pub(crate) fn mux_input(&mut self, input: MuxInput) -> CliResult<()> {
        match &mut self.kind {
            Kind::Cmaf(stage) => stage.feed(input, Instant::ZERO)?,
            Kind::Ts(stage) => stage.feed(input, Instant::ZERO)?,
            Kind::Hls { segmenter, .. } => segmenter.feed(input, Instant::ZERO)?,
            Kind::TsHls(stage) => stage.feed(input, Instant::ZERO)?,
            Kind::Progressive(stage) => stage.feed(input, Instant::ZERO)?,
            Kind::Mkv(stage) => stage.feed(input, Instant::ZERO)?,
            Kind::Flv(stage) => stage.feed(input, Instant::ZERO)?,
            Kind::Smooth(stream) => stream.segmenter.feed(input, Instant::ZERO)?,
            Kind::LlHls(stream) => stream.segmenter.feed(input, Instant::ZERO)?,
            Kind::Dash(stage) => stage.feed(input)?,
        }
        Ok(())
    }

    pub(crate) fn pump(&mut self, emit: &mut dyn Emit) -> CliResult<()> {
        let mut outputs = Vec::new();
        match &mut self.kind {
            Kind::Cmaf(stage) => drain_stage(stage.as_mut(), &mut outputs),
            Kind::Ts(stage) => drain_stage(&mut **stage, &mut outputs),
            Kind::Hls { segmenter, .. } => drain_stage(segmenter, &mut outputs),
            Kind::TsHls(stage) => drain_stage(&mut **stage, &mut outputs),
            Kind::Progressive(stage) => drain_stage(stage.as_mut(), &mut outputs),
            Kind::Mkv(stage) => drain_stage(stage.as_mut(), &mut outputs),
            Kind::Flv(stage) => drain_stage(stage.as_mut(), &mut outputs),
            Kind::Smooth(stream) => drain_stage(&mut stream.segmenter, &mut outputs),
            Kind::LlHls(stream) => {
                while let Some(output) = stream.segmenter.poll() {
                    match output {
                        LlHlsStageOutput::Part(part) => {
                            let name =
                                format!("seg{}.{}.m4s", part.segment_seq, part.part_index.value());
                            emit.side(&name, &part.bytes)?;
                            stream.open_parts.push(
                                broadcast_hls::PartSpec::new(
                                    name,
                                    broadcast_hls::DecimalSeconds::from_duration(part.duration),
                                )
                                .with_independent(part.independent),
                            );
                        }
                        LlHlsStageOutput::Segment(segment) => {
                            let name = format!("seg{}.m4s", segment.segment_seq);
                            emit.side(&name, &segment.bytes)?;
                            stream.segments.push(broadcast_hls::MediaSegment {
                                uri: name,
                                duration: broadcast_hls::DecimalSeconds::from_duration(
                                    segment.duration,
                                ),
                                discontinuous: segment.discontinuous,
                                parts: core::mem::take(&mut stream.open_parts),
                                map: Some(
                                    broadcast_hls::MapTag {
                                        uri: String::from(HLS_INIT_FILE),
                                        byte_range: None,
                                        extra_attrs: Vec::new(),
                                    }
                                    .into(),
                                ),
                                ..Default::default()
                            });
                        }
                    }
                }
            }
            Kind::Dash(stage) => {
                for (name, bytes) in stage.take_files() {
                    emit.side(&name, &bytes)?;
                }
            }
        }
        self.emit_outputs(&outputs, emit)
    }

    pub(crate) fn emit_outputs(
        &mut self,
        outputs: &[MuxOutput],
        emit: &mut dyn Emit,
    ) -> CliResult<()> {
        for output in outputs {
            match (self.opts.format, output) {
                (OutputFormat::Cmaf | OutputFormat::Ts, MuxOutput::Init(bytes)) => {
                    emit.append(&protect_init(bytes.to_vec(), &self.specs)?)?
                }
                (OutputFormat::Cmaf | OutputFormat::Ts, MuxOutput::Bytes(bytes)) => {
                    emit.append(bytes)?
                }
                (OutputFormat::Cmaf | OutputFormat::Ts, MuxOutput::Segment(segment)) => {
                    emit.append(&segment.bytes)?
                }
                (OutputFormat::Hls, MuxOutput::Segment(segment)) => {
                    let index = match &self.kind {
                        Kind::Hls { measured, .. } => measured.len(),
                        _ => 0,
                    };
                    emit.side(&format!("seg{index}.m4s"), &segment.bytes)?;
                    let secs =
                        segment.summary.duration as f64 / f64::from(segment.summary.timescale);
                    if let Kind::Hls { measured, .. } = &mut self.kind {
                        measured.push(MeasuredSegment {
                            secs,
                            discontinuous: segment.summary.discontinuous,
                        });
                    }
                }
                (OutputFormat::TsHls, MuxOutput::Segment(segment)) => {
                    emit.side(
                        &format!("seg{}.ts", segment.summary.sequence),
                        &segment.bytes,
                    )?;
                }
                (OutputFormat::Progressive, MuxOutput::Bytes(bytes)) => emit.append(bytes)?,
                (OutputFormat::Progressive, MuxOutput::BytesAt { offset, bytes }) => {
                    emit.patch(*offset, bytes)?
                }
                (OutputFormat::Mkv | OutputFormat::Flv, MuxOutput::Bytes(bytes)) => {
                    emit.append(bytes)?
                }
                (OutputFormat::Mkv | OutputFormat::Flv, MuxOutput::BytesAt { offset, bytes })
                    if emit.seekable() =>
                {
                    emit.patch(*offset, bytes)?
                }
                (OutputFormat::Smooth, MuxOutput::Segment(segment)) => {
                    if let Kind::Smooth(stream) = &mut self.kind {
                        stream.stage(segment, emit)?;
                    }
                }
                (_, MuxOutput::Text(text)) => emit.text(text)?,
                // Every CLI output states a break in-band, in its own format,
                // before its bytes are written: a TS adaptation-field
                // `discontinuity_indicator`, a new CMAF fragment whose `tfdt`
                // carries the (given or rebased) decode time, an HLS
                // `#EXT-X-DISCONTINUITY`, a new DASH Period, or a progressive
                // `stts` timeline that continues across the break. An emitted
                // marker is therefore already accounted for, and the sink has
                // no out-of-band channel to place it in.
                (_, MuxOutput::Discontinuity { .. }) => {}
                _ => {}
            }
        }
        Ok(())
    }

    pub(crate) fn finish(&mut self, emit: &mut dyn Emit) -> CliResult<()> {
        self.lengths.finish()?;
        while let Some(input) = self.lengths.poll() {
            self.interleave.feed(input, Instant::ZERO)?;
        }
        self.interleave.finish()?;
        self.drain_order(emit)?;
        if self.interleave.degraded_releases() > 0 {
            eprintln!(
                "warning: the interleave hold reached its limit {} time(s); samples left their tracks' decode order",
                self.interleave.degraded_releases()
            );
        }
        match &mut self.kind {
            Kind::Cmaf(stage) => stage.finish()?,
            Kind::Ts(stage) => stage.finish()?,
            Kind::Hls { segmenter, .. } => segmenter.finish()?,
            Kind::TsHls(stage) => stage.finish()?,
            Kind::Progressive(stage) => stage.finish()?,
            Kind::Mkv(stage) => stage.finish()?,
            Kind::Flv(stage) => stage.finish()?,
            Kind::Smooth(stream) => stream.segmenter.finish()?,
            Kind::LlHls(stream) => stream.segmenter.finish()?,
            Kind::Dash(stage) => stage.finish_segmenter()?,
        }
        self.pump(emit)?;
        match &mut self.kind {
            Kind::Hls { measured, .. } => {
                let text = render_cmaf_hls_playlist(measured)?;
                emit.text(&text)?;
            }
            Kind::TsHls(stage) => {
                let text = stage.playlist()?;
                emit.text(&text)?;
            }
            Kind::Smooth(stream) => {
                stream.place_fragments(&self.specs, emit)?;
                let text = SmoothPackager.render(&self.specs, &stream.log)?;
                emit.text(&text)?;
            }
            Kind::LlHls(stream) => {
                // The segmenter's own part target: it raises the configured one
                // to a whole number of the anchor's frames, and every part it
                // cuts is measured against that (RFC 8216bis section 4.4.4.9).
                let text =
                    render_ll_hls_playlist(&stream.segments, stream.segmenter.part_target())?;
                emit.text(&text)?;
            }
            Kind::Dash(stage) => {
                stage.finish_tracks()?;
                for (name, bytes) in stage.take_files() {
                    emit.side(&name, &bytes)?;
                }
                let text = stage.render()?;
                emit.text(&text)?;
            }
            _ => {}
        }
        Ok(())
    }
}
