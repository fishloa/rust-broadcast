impl StreamState {
    /// This PID's live track id, once it has one.
    fn live_track(&self) -> Option<TrackId> {
        match &self.track {
            Some(TrackState::Live(live)) => Some(live.track_id),
            _ => None,
        }
    }

    /// The media time of this PID's most recently delivered access unit, in
    /// the 90 kHz PES clock, when it has one.
    fn media_time(&self) -> Option<MediaTimeRange> {
        if !self.has_any {
            return None;
        }
        let pts = i64::try_from(self.fallback.0).ok()?;
        Some(MediaTimeRange::at(VIDEO_TIMESCALE, pts))
    }

    /// Count the unit in progress as dropped, once.
    fn note_unit_dropped(&mut self) {
        if !self.unit_drop_counted {
            self.unit_drop_counted = true;
            self.units_dropped = self.units_dropped.saturating_add(1);
        }
    }

    /// Report a degradation on this PID.
    fn report(
        &self,
        events: &mut VecDeque<DemuxEvent>,
        degradation: InputDegradation,
        provenance: EventProvenance,
    ) {
        report_degradation(
            events,
            self.live_track(),
            self.media_time(),
            degradation,
            provenance,
        );
    }

    /// Count `payload` into the unit in progress and read the unit's declared
    /// `PES_packet_length` once the first [`PES_LENGTH_FIELD_END`] bytes of
    /// the PES have arrived, however many packets they were split across (a
    /// long adaptation field leaves a PUSI packet with fewer).
    fn note_pes_bytes(&mut self, pusi: bool, payload: &[u8]) -> Result<()> {
        let before = if pusi {
            self.pes_declared_len = 0;
            0
        } else {
            self.pes_received
        };
        self.pes_received = if pusi {
            payload.len()
        } else {
            self.pes_received.saturating_add(payload.len())
        };
        if before < PES_LENGTH_FIELD_END {
            let take = (PES_LENGTH_FIELD_END - before).min(payload.len());
            if let (Some(room), Some(bytes)) = (
                self.pes_header.get_mut(before..before + take),
                payload.get(..take),
            ) {
                room.copy_from_slice(bytes);
            }
            if before + take == PES_LENGTH_FIELD_END {
                self.pes_declared_len = Reader::at(
                    &self.pes_header,
                    PES_LENGTH_FIELD_END - core::mem::size_of::<u16>(),
                )
                .u16("PES header")?;
            }
        }
        Ok(())
    }

    /// A report about this PID's content, located at `range`, at this PID's
    /// live track and its most recent media time.
    fn damage(
        &self,
        kind: DamageKind,
        severity: Severity,
        what: &'static str,
        range: Option<ByteRange>,
    ) -> Damage {
        let mut damage = Damage::new(kind, severity, what);
        if let Some(range) = range {
            damage = damage.with_byte_range(range);
        }
        if let Some(track) = self.live_track() {
            damage = damage.with_track(track);
        }
        if let Some(media) = self.media_time() {
            damage = damage.with_media_time(media);
        }
        damage
    }

    /// Forget this PID's old-timeline timing (see
    /// [`StreamingTsDemux::restart_timeline`]); the resolved track stays.
    fn restart_timeline(&mut self, max_pes_unit_bytes: NonZeroUsize) {
        self.carrier = initial_carrier(self.codec, max_pes_unit_bytes);
        self.fallback = (0, 0);
        self.frame_period = None;
        self.last_stamped_dts = None;
        self.units_since_stamped = 0;
        self.has_any = false;
        self.wrap = WrapState::default();
        self.last_frame_period = 0;
        self.recent_steps.clear();
        self.pending_rebase = false;
        self.pes_assembly = PesAssembly::Whole;
        self.last_payload_full = false;
        self.pes_declared_len = 0;
        self.pes_received = 0;
        self.pes_start_offset = 0;
        match &mut self.track {
            Some(TrackState::Probing { backlog, .. }) => {
                backlog.clear();
                self.backlog_bytes = 0;
                self.probe_tail.clear();
            }
            Some(TrackState::Live(live)) => match &mut live.kind {
                LiveKind::Audio { anchor, .. } => {
                    anchor.seed = None;
                    anchor.carry.clear();
                    anchor.carry_provenance = None;
                }
                LiveKind::Video { paff, .. } => paff.first_field = None,
                LiveKind::Data { .. } | LiveKind::MpegH { .. } | LiveKind::Section => {}
            },
            _ => {}
        }
    }
}

/// One access unit entering a one-behind slot: the payload and sync flag of the
/// sample it becomes, the timing it was given, and the display events it raised.
struct OneBehindAu {
    data: bytes::Bytes,
    is_sync: bool,
    damaged: bool,
    pts_uw: i128,
    dts_uw: i128,
    dts_source: DtsSource,
    display: Option<Arc<DisplayInfo>>,
    pending_events: PendingDisplayEvents,
}

/// Advance a one-behind (video/data) pending slot with a newly-built sample,
/// emitting the *previous* pending sample now that its duration is known
/// (`duration_from_pts` selects the PTS delta for data tracks, DTS delta for
/// video).
///
/// The display events an access unit raised travel **inside its slot**
/// ([`PendingOneBehind::pending_events`]) and are pushed immediately before
/// that slot's own `Sample`, with that sample's `dts`/`pts`/sync flag
/// (`docs/display-geometry/DESIGN.md` §6.5): a consumer sees the last
/// old-geometry sample, then `TrackUpdated` (if the codec config changed),
/// then `DisplayChanged`, then the first new-geometry sample - exactly the
/// order Phase 1a established for `TrackUpdated`.
fn advance_one_behind(
    pending: &mut Option<PendingOneBehind>,
    last_duration: &mut u32,
    au: OneBehindAu,
    duration_from_pts: bool,
    track_id: TrackId,
    provenance: EventProvenance,
    events: &mut VecDeque<DemuxEvent>,
) {
    let OneBehindAu {
        data,
        is_sync,
        damaged,
        pts_uw,
        dts_uw,
        dts_source,
        display,
        pending_events,
    } = au;
    // A decode timestamp that steps backwards between two wire observations is
    // a timeline break in this track (issue #4196): the IR keeps samples in
    // decode order with a non-decreasing absolute `dts`, so the reader
    // re-derives the pending sample's span from zero. The report is published
    // *after* that last old-base sample and before the first new-base one, per
    // track, with the new time base and the packet that began it.
    //
    // An unstamped access unit gets a dts interpolated forward from the
    // previous one (ISO/IEC 13818-1 §2.4.2.6), and that guess can overshoot
    // the next real stamp — a `0xBE` padding PES between two sparse subtitle
    // access units does exactly that on a real capture. The correction back to
    // the wire value is then a backward step in the emitted samples, but the
    // track's own timeline never stepped: only a wire value is evidence.
    //
    // A wire value that sits behind the program's still-running PCR is the
    // other non-break: the track moved, the program clock did not, so the
    // client's own jump detector owns that decision.
    let last_wire_dts_uw = pending.as_ref().and_then(|prev| prev.last_wire_dts_uw);
    let stepped_back_from =
        last_wire_dts_uw.filter(|&last_wire| dts_source == DtsSource::Wire && dts_uw < last_wire);
    if let Some(prev) = pending.take() {
        let span = if duration_from_pts {
            pts_uw.saturating_sub(prev.pts_uw)
        } else {
            dts_uw.saturating_sub(prev.dts_uw)
        };
        let duration = u32::try_from(span.max(0)).unwrap_or_else(|_| {
            events.push_back(DemuxEvent::damage(
                Damage::new(
                    DamageKind::LimitReached,
                    Severity::Degraded,
                    "sample duration",
                )
                .with_track(track_id),
            ));
            SATURATED_SAMPLE_DURATION
        });
        *last_duration = duration;
        let dts = to_ticks(prev.dts_uw);
        let pts = to_ticks(prev.pts_uw);
        if let Some(spec) = prev.pending_events.config {
            events.push_back(DemuxEvent::TrackUpdated(spec));
        }
        if let Some((display, changed)) = prev.pending_events.display {
            events.push_back(DemuxEvent::DisplayChanged {
                track_id,
                display,
                changed,
                dts: Some(dts),
                pts: Some(pts),
                random_access: prev.is_sync,
                provenance,
            });
        }
        events.push_back(DemuxEvent::Sample {
            track_id,
            sample: Sample {
                data: prev.data,
                timing: Some(crate::ir::SampleTiming::timed_with_duration(
                    dts, pts, duration,
                )),
                flags: SampleFlags::new(prev.is_sync).with_damaged(prev.damaged),
                provenance: Some(ts_provenance(dts, pts)),
                display: prev.display,
                protection: None,
                trim: crate::ir::SampleTrim::NONE,
            },
        });
    }
    if let Some(last_wire) = stepped_back_from {
        report_timeline_break(track_id, last_wire, dts_uw, provenance, events);
    }
    *pending = Some(PendingOneBehind {
        data,
        is_sync,
        damaged,
        pts_uw,
        dts_uw,
        last_wire_dts_uw: match dts_source {
            DtsSource::Interpolated | DtsSource::Unanchored => last_wire_dts_uw,
            DtsSource::TrackLocal | DtsSource::Wire => Some(dts_uw),
        },
        display,
        pending_events: PendingDisplayEvents::default(),
    });
    if let Some(spec) = pending_events.config {
        events.push_back(DemuxEvent::TrackUpdated(spec));
    }
    // `PendingOneBehind::pending_events`' doc claims a change parked here is
    // released with this access unit's own sample; it was instead pushed
    // before the *previous* sample (`docs/display-geometry/DESIGN.md` §6.5
    // forbids that, and it labelled one picture early). The previous slot is
    // already out, so the change belongs to the new `*pending` slot.
    let pending_events = PendingDisplayEvents {
        config: None,
        display: pending_events.display,
    };
    if let Some((display, changed)) = pending_events.display {
        events.push_back(DemuxEvent::DisplayChanged {
            track_id,
            display,
            changed,
            dts: Some(to_ticks(dts_uw)),
            pts: Some(to_ticks(pts_uw)),
            random_access: is_sync,
            provenance,
        });
    }
}

/// Flush a trailing one-behind pending sample at end of stream, reusing the
/// last-known duration (mirrors the batch tail rule: the final sample repeats
/// the previous sample's duration, or `0` if there was only ever one sample),
/// after the display events that access unit raised.
fn flush_one_behind(
    pending: &mut Option<PendingOneBehind>,
    last_duration: u32,
    track_id: TrackId,
    provenance: EventProvenance,
    events: &mut VecDeque<DemuxEvent>,
) {
    if let Some(p) = pending.take() {
        let dts = to_ticks(p.dts_uw);
        let pts = to_ticks(p.pts_uw);
        if let Some(spec) = p.pending_events.config {
            events.push_back(DemuxEvent::TrackUpdated(spec));
        }
        if let Some((display, changed)) = p.pending_events.display {
            events.push_back(DemuxEvent::DisplayChanged {
                track_id,
                display,
                changed,
                dts: Some(dts),
                pts: Some(pts),
                random_access: p.is_sync,
                provenance,
            });
        }
        events.push_back(DemuxEvent::Sample {
            track_id,
            sample: Sample {
                data: p.data,
                timing: Some(crate::ir::SampleTiming::timed_with_duration(
                    dts,
                    pts,
                    last_duration,
                )),
                flags: SampleFlags::new(p.is_sync).with_damaged(p.damaged),
                provenance: Some(ts_provenance(dts, pts)),
                display: p.display,
                protection: None,
                trim: crate::ir::SampleTrim::NONE,
            },
        });
    }
}

/// [`annexb_to_length_prefixed`] without access unit delimiters (NAL type 9):
/// a second field merged into the first field's sample must not introduce a
/// second AUD into the access unit.
fn annexb_to_length_prefixed_no_aud(annexb: &[u8]) -> Vec<u8> {
    broadcast_bitstream::annexb::length_prefix(
        annexb.len(),
        iter_annexb_nals(annexb).filter(|nal| {
            nal_unit_type(NalCodec::Avc, nal) != Some(broadcast_bitstream::nal::AVC_NAL_AUD)
        }),
    )
}

/// Build a video sample's coded bytes + sync flag from one Annex B (or raw
/// MPEG-2) access unit.
fn video_sample_bytes(codec: VideoCodec, au_data: &bytes::Bytes) -> (bytes::Bytes, bool) {
    match codec {
        VideoCodec::H264 => {
            // Random-access anchor: IDR OR an open-GOP RAP signal (a
            // recovery-point SEI, or pragmatically an SPS in the AU) —
            // issue #595. Broadcast H.264 is frequently open-GOP and never
            // codes an IDR at all, so IDR-only detection would never anchor
            // a segment.
            let is_rap = access_unit_is_rap(NalCodec::Avc, au_data, false);
            (annexb_to_length_prefixed(au_data).into(), is_rap)
        }
        VideoCodec::Hevc => {
            let mut irap = false;
            let bytes = annexb_to_length_prefixed_with(au_data, |nal| {
                irap |= is_keyframe_nal(NalCodec::Hevc, nal);
            });
            (bytes.into(), irap)
        }
        VideoCodec::Vvc => {
            let mut irap = false;
            let bytes = annexb_to_length_prefixed_with(au_data, |nal| {
                irap |= is_keyframe_nal(NalCodec::Vvc, nal);
            });
            (bytes.into(), irap)
        }
        VideoCodec::Mpeg2 => (
            au_data.clone(),
            broadcast_bitstream::h262::mpeg2_is_sync(au_data),
        ),
    }
}

fn scale_plan_durations(plan: &mut Option<AudioPlan<'_>>, scale: u32) {
    if scale > 1
        && let Some(p) = plan
    {
        for f in &mut p.frames {
            f.duration = f.duration.saturating_mul(scale);
        }
    }
}

/// One audio frame resolved by [`plan_audio_frames`].
struct PlannedFrame<'a> {
    /// Sample bytes to emit; `None` for a frame with no payload after its
    /// header (still advances the cursor by its duration).
    data: Option<alloc::borrow::Cow<'a, [u8]>>,
    /// Intrinsic duration in track-timescale ticks (= samples).
    duration: u32,
    /// The frame *began* in the carried bytes, i.e. in the previous PES.
    from_carry: bool,
    /// Offset in the planned buffer where the frame (with any E-AC-3 dependent
    /// substreams folded into it) starts.
    start: usize,
    /// Offset in the planned buffer one past the frame's last byte.
    end: usize,
}

/// The frames cut from `carry ++ payload`, plus what to carry forward.
struct AudioPlan<'a> {
    frames: Vec<PlannedFrame<'a>>,
    /// Unfinished tail to carry into the next PES payload.
    tail: &'a [u8],
    /// Some frame (or the start of the tail) *commenced* in this payload —
    /// only then does this PES's wire PTS describe a frame boundary
    /// (ISO/IEC 13818-1 §2.4.3.7: the PTS is of the first access unit that
    /// *commences* in the PES packet).
    commences: bool,
    /// `false` when a non-empty carry did not join cleanly onto this payload
    /// (the carried bytes were not really a frame start, or the frame they
    /// began is not followed by another valid header): the caller drops the
    /// carry and plans the payload alone.
    carry_ok: bool,
}

fn plan_with<'a, F: FrameSync>(
    data: &'a [u8],
    carry_len: usize,
    shape: impl Fn(&F::Hdr) -> (usize, u32),
    findings: &mut broadcast_bitstream::Findings,
) -> AudioPlan<'a> {
    let split = split_frames_with_tail::<F>(data, findings);
    let carry_ok = carry_len == 0
        || match split.frames().first() {
            // The carried frame must start at byte 0 and, when enough bytes
            // follow to tell, be followed by another valid header — otherwise
            // a false sync in the previous payload's last bytes would swallow
            // real frames of this one. (An E-AC-3 access unit's dependent
            // substreams are folded in, so what follows is the next AU.)
            Some(&(0, f, _)) => {
                data.len() == f.len() || !matches!(F::parse(&data[f.len()..]), SyncParse::NotSync)
            }
            Some(_) => false,
            None => split.tail_start() == 0,
        };
    let frames: Vec<PlannedFrame<'a>> = split
        .frames()
        .iter()
        .map(|&(start, f, ref h)| {
            let (header_len, duration) = shape(h);
            PlannedFrame {
                data: F::payload(h, f, header_len),
                duration,
                from_carry: start < carry_len,
                start,
                end: start + f.len(),
            }
        })
        .collect();
    let tail = &data[split.tail_start()..];
    let commences = frames.iter().any(|f| !f.from_carry)
        || (!tail.is_empty() && split.tail_start() >= carry_len && F::tail_starts_new_unit(tail));
    AudioPlan {
        frames,
        tail,
        commences,
        carry_ok,
    }
}

/// Cut `data` (= carry ++ one PES payload; the first `carry_len` bytes are the
/// carry) into frames for the two families whose frames can straddle a PES
/// boundary. `None` for the other families.
fn plan_audio_frames<'a>(
    kind: &AudioKind,
    data: &'a [u8],
    carry_len: usize,
    findings: &mut broadcast_bitstream::Findings,
) -> Option<AudioPlan<'a>> {
    match kind {
        AudioKind::Aac => Some(plan_with::<AdtsSync>(
            data,
            carry_len,
            |h| {
                (
                    adts_header_len(h),
                    AAC_SAMPLES_PER_FRAME * (h.num_raw_data_blocks() as u32 + 1),
                )
            },
            findings,
        )),
        AudioKind::MpegAudio { samples_per_frame } => {
            let spf = *samples_per_frame;
            Some(plan_with::<MpegAudioSync>(
                data,
                carry_len,
                move |_| (0, spf),
                findings,
            ))
        }
        AudioKind::Ac3 => Some(plan_with::<Ac3Sync>(
            data,
            carry_len,
            |_| (0, AC3_SAMPLES_PER_SYNCFRAME),
            findings,
        )),
        AudioKind::Eac3 => Some(plan_with::<Eac3Sync>(
            data,
            carry_len,
            |h| (0, h.samples_per_frame()),
            findings,
        )),
        AudioKind::Dts => Some(plan_with::<DtsSync>(
            data,
            carry_len,
            |h| (0, h.samples_per_frame()),
            findings,
        )),
        AudioKind::Ac4 { sample_delta } => {
            let delta = *sample_delta;
            Some(plan_with::<Ac4Sync>(
                data,
                carry_len,
                move |h| (h.header_len(), delta),
                findings,
            ))
        }
    }
}

/// How many leading bytes of `data` merely finish the ADTS frame held in the
/// track's carry (0 when nothing is carried or the carry is not a frame start).
/// Those bytes are mid-frame and must not be scanned for a codec-config header.
fn carried_frame_remainder(live: &LiveTrack, data: &[u8]) -> usize {
    let LiveKind::Audio {
        kind: AudioKind::Aac,
        anchor,
        ..
    } = &live.kind
    else {
        return 0;
    };
    if anchor.carry.is_empty() {
        return 0;
    }
    let mut head = [0u8; ADTS_HEADER_SIZE];
    let have = anchor.carry.len().min(ADTS_HEADER_SIZE);
    head[..have].copy_from_slice(&anchor.carry[..have]);
    let need = ADTS_HEADER_SIZE - have;
    if need > data.len() {
        // Header still incomplete after this payload: all of it is mid-frame.
        return data.len();
    }
    head[have..].copy_from_slice(&data[..need]);
    match AdtsSync::parse(&head) {
        SyncParse::Frame(_, flen) => flen.saturating_sub(anchor.carry.len()).min(data.len()),
        _ => 0,
    }
}

/// Drop any held cross-PES carry on a live audio track (issue #1160): called
/// when bytes were lost between two payloads (continuity gap, dropped or
/// over-budget PES) or the codec config changed, so the held tail can no
/// longer be joined to what follows.
///
/// An E-AC-3 track holding back its final access unit (issue #1186) holds a
/// COMPLETE access unit received intact in an earlier PES alongside the
/// partial tail: only the tail is damaged, so the whole held access unit is
/// emitted ([`flush_audio_carry`]) before the carry is dropped.
fn clear_audio_carry(stream: &mut StreamState, events: &mut VecDeque<DemuxEvent>) -> Result<()> {
    if let Some(TrackState::Live(live)) = stream.track.as_mut()
        && let LiveTrack {
            track_id,
            kind: LiveKind::Audio { kind, anchor, .. },
            ..
        } = live.as_mut()
    {
        if anchor.hold_final_au {
            flush_audio_carry(kind, anchor, *track_id, events)?;
        }
        anchor.carry.clear();
    }
    Ok(())
}

/// `slice` as a view of `buffer` when it lies inside it (no copy), else a copy.
fn view_of(buffer: &bytes::Bytes, slice: &[u8]) -> bytes::Bytes {
    let start = buffer.as_ptr() as usize;
    let at = slice.as_ptr() as usize;
    let inside =
        at >= start && at.saturating_add(slice.len()) <= start.saturating_add(buffer.len());
    if inside {
        buffer.slice_ref(slice)
    } else {
        bytes::Bytes::copy_from_slice(slice)
    }
}

/// The bytes of one planned frame: a view of the buffer it was planned over
/// (the joined carry and payload, or the payload alone after a failed join), a
/// copy only when the planner rebuilt the frame.
fn shared_frame(joined: &bytes::Bytes, payload: &bytes::Bytes, frame: &[u8]) -> bytes::Bytes {
    let in_joined = view_of(joined, frame);
    if core::ptr::eq(in_joined.as_ptr(), frame.as_ptr()) {
        in_joined
    } else {
        view_of(payload, frame)
    }
}

/// Split one access unit into its coded frames and emit each immediately
/// (audio needs no lookahead: duration is intrinsic per split-frame family).
///
/// `anchor` carries the frame-exact running dts/pts cursor across access
/// units (issue B5, media plane step-2 fix wave 1): this access unit's base
/// track-tick position (`dts0`/`pts0`) is either that running cursor (the
/// steady state — no dependency on the lossy 90 kHz wire stamp at all) or a
/// fresh rescale of `dts_uw`/`pts_uw` on the very first access unit or a
/// genuine discontinuity (see [`AudioAnchor`]); every frame split out of
/// this AU then advances from that base by its own `elapsed` intrinsic
/// samples, exactly as before.
fn emit_audio_au(
    kind: &AudioKind,
    sample_rate: Timescale,
    anchor: &mut AudioAnchor,
    au_data: &bytes::Bytes,
    pts_uw: i128,
    dts_uw: i128,
    track_id: TrackId,
    provenance: EventProvenance,
    events: &mut VecDeque<DemuxEvent>,
) -> Result<TrackId> {
    // Resolve this AU's track-tick base: reuse the running frame-exact
    // cursor in the steady state, or (re-)anchor from the wire clock when
    // there is no cursor yet or it has drifted beyond the discontinuity
    // threshold — a genuine gap, not the ±1-tick rounding noise the old
    // per-AU rescale mistook for one.
    // Snapshot the (all-`Copy`) seed up front, so every later "is there a
    // cursor?" decision reads the same value without needing a second
    // borrow-and-`expect` of `anchor.seed` to restate an invariant the
    // compiler cannot see.
    //
    // Cross-PES carry (issue #1160). For the MPEG-audio and ADTS families the
    // unfinished tail of the previous PES payload (`anchor.carry`) is joined in
    // front of this payload, so a frame straddling the boundary is recovered
    // whole. It takes the cursor position — which is exactly the time of the
    // PES in which it *started* (the PES's PTS, plus the intrinsic durations
    // of the frames before it) — and every later frame follows from it by the
    // usual frame-exact accumulation. This PES's own wire stamp refers to the
    // first frame that *commences* in it, i.e. one carried-frame duration
    // past the cursor, so the drift check below compares against
    // `cursor + lead`. When the wire stamp instead re-anchors the track, the
    // carried frame is placed `lead` before it. A carry that does not really
    // continue (a genuine splice: the new payload does not follow the held
    // tail with a valid header) is rejected by `plan_with`, never emitted.
    let carry = core::mem::take(&mut anchor.carry);
    let (shared, carry_len): (bytes::Bytes, usize) = if carry.is_empty() {
        (au_data.clone(), 0)
    } else {
        (
            bytes::Bytes::from([carry.as_slice(), &au_data[..]].concat()),
            carry.len(),
        )
    };
    let data: &[u8] = &shared;
    let mut findings = broadcast_bitstream::Findings::new();
    let mut plan = plan_audio_frames(kind, data, carry_len, &mut findings);
    if carry_len > 0 && plan.as_ref().is_none_or(|p| !p.carry_ok) {
        // The carried bytes did not join cleanly (a false sync at the end of
        // the previous payload): resync on this payload alone.
        plan = plan_audio_frames(kind, au_data, 0, &mut findings);
    }
    report_parse_findings(
        events,
        findings,
        provenance
            .packet_index
            .unwrap_or(0)
            .saturating_mul(TS_PACKET_BYTES),
        Some(track_id),
        Some(MediaTimeRange::at(VIDEO_TIMESCALE, to_ticks(dts_uw))),
    );
    scale_plan_durations(&mut plan, anchor.duration_scale);
    let lead_ticks: i64 = plan.as_ref().map_or(0, |p| {
        p.frames
            .iter()
            .filter(|f| f.from_carry)
            .map(|f| f.duration as i64)
            .sum()
    });
    let seed = anchor.seed;
    let mut expected_dts_uw = None;
    let mut fresh_anchor = match &seed {
        None => true,
        Some(seed) => {
            let expected = seed.anchor_dts_uw
                + ((seed.ticks_since_anchor + lead_ticks) as i128
                    * i128::from(VIDEO_TIMESCALE.get()))
                    / i128::from(sample_rate.get());
            expected_dts_uw = Some(expected);
            (dts_uw - expected).abs() > audio_discontinuity_threshold_90k(sample_rate)
        }
    };
    // No frame commences in this payload (it only finishes the carried one):
    // its wire stamp, if any, does not describe a frame boundary, so it is
    // no evidence of a discontinuity.
    if seed.is_some() && plan.as_ref().is_some_and(|p| !p.commences) {
        fresh_anchor = false;
    }
    // A COMPLETE access unit held back from the previous PES (E-AC-3
    // dependent-substream hold-back, #1186) belongs to the OLD timeline: it was
    // received whole in that PES and only held for a possible dependent frame.
    // When this PES re-anchors, those frames are emitted at the old cursor
    // (where the hold-back left it) and only a frame that really straddles the
    // PES boundary is placed `lead` before the new wire stamp. (When the PES
    // continues the old timeline, cursor and wire agree and nothing differs.)
    let mut held_done = 0usize;
    let mut held_ticks = 0i64;
    if fresh_anchor
        && carry_len > 0
        && let (Some(seed), Some(p)) = (&seed, &plan)
    {
        for f in p
            .frames
            .iter()
            .take_while(|f| f.from_carry && f.end <= carry_len)
        {
            if let Some(payload) = &f.data {
                let mut sample = Sample::from_raw(
                    shared_frame(&shared, au_data, payload),
                    Some(seed.next_dts + held_ticks),
                    Some(seed.next_pts + held_ticks),
                    Some(f.duration),
                )?;
                if let Some(prov) = anchor.carry_provenance {
                    sample = sample.with_provenance(prov);
                }
                events.push_back(DemuxEvent::Sample { track_id, sample });
            }
            held_ticks += f.duration as i64;
            held_done += 1;
        }
    }
    let lead_ticks = lead_ticks - held_ticks;
    // Only signal a discontinuity when re-anchoring an ALREADY-seeded track
    // (the very first access unit establishes the anchor, it doesn't
    // "discontinue" from anything). The re-anchor re-derives the track's
    // decode timestamps from the wire clock, so it is reported per track and
    // as a timeline repair (issue #4196).
    if fresh_anchor && let Some(expected) = expected_dts_uw {
        report_timeline_break(track_id, expected, dts_uw, provenance, events);
    }
    let (dts0, pts0) = match (fresh_anchor, &seed) {
        (false, Some(seed)) => (seed.next_dts, seed.next_pts),
        // (Re-)anchoring on the wire stamp: it describes the first frame that
        // commences in this PES, which is `lead_ticks` after a carried frame.
        _ => (
            rescale_to_track(dts_uw, sample_rate) - lead_ticks,
            rescale_to_track(pts_uw, sample_rate) - lead_ticks,
        ),
    };

    // A live observation of a dependent substream (one folded into its access
    // unit, ETSI TS 102 366 §E.1.3.1.2) turns the hold-back on even when the
    // announced `dec3` carries none: a track promoted from an unverified or
    // broken-chain first frame (a lossy capture) announces no dependent
    // substream, yet a dependent frame can still begin a later PES. The
    // `dec3` is not changed after announcement; this only stops later
    // dependent frames being orphaned. A dependent frame that began a PES
    // before any was observed is still lost (it has nothing to join).
    if matches!(kind, AudioKind::Eac3)
        && !anchor.hold_final_au
        && let Some(p) = &plan
        && p.frames.iter().any(|f| {
            matches!(
                Eac3Sync::parse(&data[f.start..f.end]),
                SyncParse::Frame(_, first_len) if first_len < f.end - f.start
            )
        })
    {
        anchor.hold_final_au = true;
    }

    let mut elapsed = 0u64;
    // E-AC-3 dependent-substream hold-back (issue #1186): the final whole
    // access unit may still gain a dependent substream from the next PES, so it
    // is carried instead of emitted — together with whatever partial tail
    // follows it, provided the two are contiguous and fit the carry bound.
    let carry_limit = audio_carry_limit(kind);
    let held_from: Option<usize> = plan.as_ref().and_then(|p| {
        let last = p.frames.last()?;
        let tail_start = data.len() - p.tail.len();
        (matches!(kind, AudioKind::Eac3)
            && anchor.hold_final_au
            && last.data.is_some()
            && last.end == tail_start
            && data.len() - last.start <= carry_limit)
            .then_some(last.start)
    });
    // Every frame split out of this access unit came from the same PES packet,
    // so they share that PES header's raw 90 kHz wire stamps — that, not the
    // rescaled per-frame value, is what `Provenance` means (media plane step
    // 2c: the source container's original stamps, pre-unwrap).
    let au_provenance = ts_provenance(to_ticks(dts_uw), to_ticks(pts_uw));
    // Build one audio Sample at `elapsed` samples into this access unit:
    // `dts0`/`pts0` (the AU's resolved track-tick base) plus the per-frame
    // `elapsed` intrinsic samples (issue #556 semantics preserved exactly —
    // media plane step 2c stores them directly instead of discarding them
    // into a write-only `SourceTiming`; issue B5: `dts0`/`pts0` are now
    // frame-exact rather than re-derived from the lossy wire clock per AU).
    let audio_sample = |data: bytes::Bytes, duration: u32, elapsed: u64| -> Result<Sample> {
        let dts = dts0 + elapsed as i64;
        let pts = pts0 + elapsed as i64;
        Ok(
            Sample::from_raw(data, Some(dts), Some(pts), Some(duration))?
                .with_provenance(au_provenance),
        )
    };
    match kind {
        // AAC (ISO/IEC 13818-7 §6.2): the CRC (if present) is stripped with the
        // header (C11, #1012) and duration scales with the raw data blocks the
        // frame carries — both folded into `plan_audio_frames`.
        AudioKind::Aac
        | AudioKind::MpegAudio { .. }
        | AudioKind::Ac3
        | AudioKind::Eac3
        | AudioKind::Dts
        | AudioKind::Ac4 { .. } => {
            if let Some(plan) = &plan {
                for (i, f) in plan.frames.iter().enumerate().skip(held_done) {
                    if held_from.is_some() && i + 1 == plan.frames.len() {
                        // Held back in `anchor.carry` below: neither emitted
                        // nor counted into the cursor.
                        break;
                    }
                    if let Some(payload) = &f.data {
                        events.push_back(DemuxEvent::Sample {
                            track_id,
                            sample: audio_sample(
                                shared_frame(&shared, au_data, payload),
                                f.duration,
                                elapsed,
                            )?,
                        });
                    }
                    elapsed += f.duration as u64;
                }
            }
        }
    }

    // Advance the persistent anchor by this AU's total intrinsic duration so
    // the *next* AU continues the frame-exact cursor instead of re-deriving
    // it from the wire clock (issue B5). `anchor_dts_uw`/`anchor_pts_uw`/
    // `ticks_since_anchor` stay fixed at the point they were last
    // (re-)established (this AU's own values, on a fresh anchor; carried
    // forward otherwise) — they exist purely to predict the *next* AU's
    // expected wire position for drift detection, never to derive a dts/pts.
    let (anchor_dts_uw, anchor_pts_uw, ticks_since_anchor) = match (fresh_anchor, &seed) {
        (false, Some(seed)) => (
            seed.anchor_dts_uw,
            seed.anchor_pts_uw,
            seed.ticks_since_anchor,
        ),
        // The wire anchor sits `lead_ticks` past the cursor's start (the
        // carried frame precedes it), so the cursor is already that far on.
        _ => (dts_uw, pts_uw, -lead_ticks),
    };
    anchor.seed = Some(AudioAnchorSeed {
        next_dts: dts0 + elapsed as i64,
        next_pts: pts0 + elapsed as i64,
        anchor_dts_uw,
        anchor_pts_uw,
        ticks_since_anchor: ticks_since_anchor + elapsed as i64,
    });
    // Hold the unfinished tail for the next PES of this PID — never more than
    // one frame's worth (see [`audio_carry_limit`]).
    if let Some(from) = held_from {
        anchor.carry = data[from..].to_vec();
        anchor.carry_provenance = Some(au_provenance);
    } else if let Some(plan) = &plan {
        if plan.tail.len() <= carry_limit {
            anchor.carry = plan.tail.to_vec();
            anchor.carry_provenance = Some(au_provenance);
        } else {
            events.push_back(DemuxEvent::damage(
                Damage::new(
                    DamageKind::MediaUnitDropped,
                    Severity::Degraded,
                    "audio frame tail",
                )
                .with_track(track_id),
            ));
        }
    }
    Ok(track_id)
}

/// Emit the whole frames still held in a live audio track's carry at end of
/// input (issue #1186): the E-AC-3 final access unit held back for a possible
/// dependent substream (see [`AudioAnchor::hold_final_au`]). A partial frame
/// tail yields no whole frame and is dropped, as before.
fn flush_audio_carry(
    kind: &AudioKind,
    anchor: &mut AudioAnchor,
    track_id: TrackId,
    events: &mut VecDeque<DemuxEvent>,
) -> Result<()> {
    let carry = core::mem::take(&mut anchor.carry);
    let (Some(seed), false) = (anchor.seed, carry.is_empty()) else {
        return Ok(());
    };
    let mut findings = broadcast_bitstream::Findings::new();
    let mut plan = plan_audio_frames(kind, &carry, 0, &mut findings);
    for finding in findings.into_vec() {
        events.push_back(DemuxEvent::damage(
            Damage::from(finding).with_track(track_id),
        ));
    }
    scale_plan_durations(&mut plan, anchor.duration_scale);
    let Some(plan) = plan else {
        return Ok(());
    };
    let mut elapsed = 0i64;
    for f in &plan.frames {
        if let Some(payload) = &f.data {
            let mut sample = Sample::from_raw(
                payload.to_vec(),
                Some(seed.next_dts + elapsed),
                Some(seed.next_pts + elapsed),
                Some(f.duration),
            )?;
            if let Some(p) = anchor.carry_provenance {
                sample = sample.with_provenance(p);
            }
            events.push_back(DemuxEvent::Sample { track_id, sample });
        }
        elapsed += f.duration as i64;
    }
    // Advance the cursor past what was emitted: on a mid-stream flush (the
    // carry is dropped after a loss) the next access unit must not be stamped
    // on top of the one just flushed.
    anchor.seed = Some(AudioAnchorSeed {
        next_dts: seed.next_dts + elapsed,
        next_pts: seed.next_pts + elapsed,
        ticks_since_anchor: seed.ticks_since_anchor + elapsed,
        ..seed
    });
    Ok(())
}

/// Does this E-AC-3 config carry dependent substreams (a `dec3` substream entry
/// with `num_dep_sub > 0`, ETSI TS 102 366 §F.6.2.12, or a `chan_loc` built
/// from a dependent frame's `chanmap`, §F.6.2.13)? Only then can a dependent
/// frame begin a PES, so only then is the final access unit held back (see
/// [`AudioAnchor::hold_final_au`]). `num_dep_sub` alone is not enough: it is
/// the dependent frame's `substreamid`, which is 0 for the first one.
fn eac3_has_dependent_substreams(config: &CodecConfig) -> bool {
    matches!(config, CodecConfig::Eac3 { config, .. }
        if config.substreams.iter().any(|s| s.num_dep_sub > 0 || s.chan_loc.is_some()))
}

/// Apply one access unit to an already-live track, emitting whatever
/// [`DemuxEvent::Sample`]s it resolves.
///
/// `provenance` is the track's PID sidecar, stamped on any
/// [`DemuxEvent::DisplayChanged`] raised for this access unit. `display` is
/// the display state decided for it by [`LiveTrack::display`] (after that
/// tracker has advanced), which its `Sample` carries.
fn push_live_au(
    live: &mut LiveTrack,
    data: &bytes::Bytes,
    pts_uw: i128,
    dts_uw: i128,
    dts_source: DtsSource,
    provenance: EventProvenance,
    display: Option<Arc<DisplayInfo>>,
    events: &mut VecDeque<DemuxEvent>,
) -> Result<()> {
    (|| -> Result<()> {
        let track_id = live.track_id;
        let live_damaged = live.damaged_au;
        match &mut live.kind {
            LiveKind::Video {
                pending,
                last_duration,
                codec,
                paff,
            } => {
                use broadcast_bitstream::slice_header::AvcPicture;
                // The events this access unit raises travel with its own slot and
                // are pushed immediately before its Sample (design §6.5). A PAFF
                // second field merges into the first field's slot below, so its
                // events are carried over into that slot.
                let raised = PendingDisplayEvents {
                    config: live.pending_config.take(),
                    display: live.display.take(),
                };
                let (bytes, is_sync) = video_sample_bytes(*codec, data);
                let mut this_field = None;
                if *codec == VideoCodec::H264
                    && let AvcPicture::Field(second) = paff.params.classify_au(data)
                {
                    if let (Some(first), Some(p)) = (paff.first_field, pending.as_mut())
                        && first.pairs_with(&second)
                        && (0..=MAX_FIELD_PAIR_DTS_TICKS).contains(&(dts_uw - p.dts_uw))
                    {
                        // Second field of a complementary pair: one sample, the
                        // first field's timestamps; drop its AUD (one AU = one AUD).
                        let raised = PendingDisplayEvents {
                            config: p.pending_events.config.take().or(raised.config),
                            display: p.pending_events.display.take().or(raised.display),
                        };
                        let second = annexb_to_length_prefixed_no_aud(data);
                        let mut merged = Vec::with_capacity(p.data.len() + second.len());
                        merged.extend_from_slice(&p.data);
                        merged.extend_from_slice(&second);
                        p.data = merged.into();
                        p.damaged |= live_damaged;
                        p.pending_events = raised;
                        paff.first_field = None;
                        return Ok(());
                    }
                    this_field = Some(second);
                }
                paff.first_field = this_field;
                advance_one_behind(
                    pending,
                    last_duration,
                    OneBehindAu {
                        data: bytes,
                        is_sync,
                        damaged: live_damaged,
                        pts_uw,
                        dts_uw,
                        dts_source,
                        display,
                        pending_events: raised,
                    },
                    false,
                    track_id,
                    provenance,
                    events,
                );
            }
            LiveKind::Data {
                pending,
                last_duration,
            } if dts_source == DtsSource::Unanchored => {
                // A data access unit with no time to give it (a padding PES or
                // an unstamped private PES ahead of the PID's first stamp) is
                // delivered untimed, as a section is, rather than stamped
                // 0: a zero there read as a time tens of thousands of seconds
                // before the media (broadcast-client #4859).
                flush_one_behind(pending, *last_duration, track_id, provenance, events);
                let mut sample = Sample::new(data.clone(), None, None, None, true)?;
                sample.flags = sample.flags.with_damaged(live_damaged);
                events.push_back(DemuxEvent::Sample { track_id, sample });
            }
            LiveKind::Data {
                pending,
                last_duration,
            } => {
                advance_one_behind(
                    pending,
                    last_duration,
                    OneBehindAu {
                        data: data.clone(),
                        is_sync: true,
                        damaged: live_damaged,
                        pts_uw,
                        dts_uw,
                        dts_source,
                        display,
                        pending_events: PendingDisplayEvents::default(),
                    },
                    true,
                    track_id,
                    provenance,
                    events,
                );
            }
            LiveKind::Audio {
                sample_rate,
                kind,
                anchor,
                ..
            } => {
                // Sticky: the announced config says whether dependents exist, and
                // `emit_audio_au` also sets it on seeing one (a track promoted from
                // an unverified first frame announces no dependent substream).
                anchor.hold_final_au |= eac3_has_dependent_substreams(&live.config);
                let first_new = events.len();
                emit_audio_au(
                    kind,
                    *sample_rate,
                    anchor,
                    data,
                    pts_uw,
                    dts_uw,
                    track_id,
                    provenance,
                    events,
                )?;
                if live_damaged {
                    for event in events.iter_mut().skip(first_new) {
                        if let DemuxEvent::Sample { sample, .. } = event {
                            sample.flags = sample.flags.with_damaged(true);
                        }
                    }
                }
            }
            LiveKind::MpegH {
                pending,
                last_duration,
            } => {
                let is_sync = find_mpegh3da_config(data).is_some();
                advance_one_behind(
                    pending,
                    last_duration,
                    OneBehindAu {
                        data: data.clone(),
                        is_sync,
                        damaged: live_damaged,
                        pts_uw,
                        dts_uw,
                        dts_source,
                        display,
                        pending_events: PendingDisplayEvents::default(),
                    },
                    true,
                    track_id,
                    provenance,
                    events,
                );
            }
            LiveKind::Section => {
                // Sections carry no timestamp at all (`pts_uw`/`dts_uw` are dummy
                // zeros from `on_completed_section`, never read here) — emit
                // immediately, no lookahead, and never fabricate a dts/pts/duration.
                events.push_back(DemuxEvent::Sample {
                    track_id,
                    sample: Sample::new(data.clone(), None, None, None, true)?,
                });
            }
        }
        Ok(())
    })()
}

/// Track a live track's in-band codec-configuration **content**, access unit by
/// access unit, returning the new config when that content actually changes
/// (r04-W51).
///
/// "The content a decoder configuration would contain" — never the framing, and
/// never a single access unit's view of it:
///
/// * **AVC/HEVC**: the parameter sets themselves. A probe over *one* access
///   unit cannot see an SPS that arrived in an earlier one, and encoders
///   routinely split SPS and PPS across access units (and put both in the
///   first). Each set is therefore remembered as it appears — VPS, SPS and PPS
///   tracked separately — and the event fires only when one of them actually
///   changes value, or one goes from absent to present. That also makes an
///   identical repeat (the common case: the same SPS+PPS in every keyframe)
///   emit nothing.
/// * **AAC**: the `AudioSpecificConfig` the ADTS header implies — its
///   `audioObjectType`, `samplingFrequencyIndex` and `channelConfiguration`
///   only (ISO/IEC 14496-3 §1.6.2.1). The *raw* ADTS header must never be
///   compared: it also carries the 13-bit `aac_frame_length`, which differs on
///   every single frame, so comparing it reported a config change for
///   practically every AAC access unit.
/// * **Anything else** (no in-band config): `None` — MPEG-2 video's config is
///   only geometry and opaque data's comes from the PMT, so a change cannot be
///   seen here. Those keep their original config, exactly as documented.
fn reprobe_if_config_changed(
    stream: &mut StreamState,
    live: &mut LiveTrack,
    data: &[u8],
    findings: &mut broadcast_bitstream::Findings,
) -> Option<(CodecConfig, Timescale)> {
    let changed = match stream.codec {
        Codec::H264 | Codec::Hevc => {
            observe_parameter_sets(stream.codec, data, &mut live.parameter_sets)
        }
        Codec::Aac => {
            let (_, hdr) = counted_scan(data, |scan| find_sync::<AdtsSync>(data, scan))?;
            // Serializing an ADTS-derived config cannot fail (no `trailing`,
            // buffer sized by `serialized_len`); degrade to "no observation"
            // rather than carry an `unwrap` in library code.
            let asc = AudioSpecificConfig::from_adts_header(&hdr)
                .try_to_bytes()
                .ok()?;
            if live.config_header.as_deref() == Some(asc.as_slice()) {
                false
            } else {
                live.config_header = Some(asc);
                true
            }
        }
        _ => return None,
    };
    if !changed {
        return None;
    }
    // A fresh probe recovers the new config with the same code path the first
    // one used. For AVC/HEVC the probe needs the parameter sets, which may be
    // spread over several access units, so it is fed the accumulated set: the
    // probe's own accumulation is seeded from the track's, and this access
    // unit's copies are appended.
    let descriptors = stream.descriptors.clone();
    let mut probe = initial_probe(stream.codec);
    seed_probe_parameter_sets(&mut probe, &live.parameter_sets);
    let recovered = finalize_probe(stream.codec, &descriptors, &mut probe, data, findings);
    let (config, timescale, _kind) = recovered?;
    Some((config, timescale))
}

/// The [`NalCodec`] of a video [`Codec`] whose parameter sets are validated.
fn nal_codec_of(codec: Codec) -> NalCodec {
    match codec {
        Codec::Hevc => NalCodec::Hevc,
        _ => NalCodec::Avc,
    }
}

/// Count the parameter-set NALs in `data` that look like one (header type
/// SPS/PPS, or VPS/SPS/PPS for HEVC) but fail
/// [`parameter_set_is_valid`](broadcast_bitstream::nal::parameter_set_is_valid).
fn count_invalid_parameter_sets(codec: Codec, data: &[u8]) -> usize {
    match codec {
        Codec::H264 | Codec::Hevc => {
            broadcast_bitstream::annexb::parameter_sets(nal_codec_of(codec), data).invalid_count()
        }
        _ => 0,
    }
}

/// The parameter sets a track has seen, each remembered separately so an
/// SPS/PPS split across access units still compares as a whole (r04-W51).
#[derive(Default, Clone)]
struct ParameterSets {
    vps: ParamSlot,
    sps: ParamSlot,
    pps: ParamSlot,
}

/// Upper bound on distinct PPS ids remembered: `pic_parameter_set_id` is in
/// the range 0 to 255 for H.264 (ITU-T H.264 clause 7.4.2.2,
/// `private/specs/itu_t_h264_avc.pdf`) and 0 to 63 for H.265 (ITU-T H.265
/// clause 7.4.3.3, `private/specs/itu_t_h265_hevc.pdf`), so a conformant
/// stream never names more than 256 distinct ids; it only bounds a hostile
/// one.
const MAX_SEEN_PARAMETER_SETS: usize = 256;

/// One parameter-set type's state: the NAL the track's config is built from
/// (`current`) and, for PPS, the content last announced for each id (`by_id`).
///
/// Encoders routinely carry several PPS ids at once — orf1 cycles three
/// (issue #1166) — and re-send them in a rotating order. A single "last seen"
/// slot compared against each arrival reads every rotation step as a change
/// (A, B, A, B, ...). The PPS is therefore keyed by its
/// `pic_parameter_set_id` (the first syntax element of H.264 §7.3.2.2 and
/// H.265 §7.3.2.3.1): re-sending an id with the **same** bytes is never a
/// change, however the ids interleave; an id announced for the first time, or
/// re-announced with **different** bytes, is. The latter makes A -> B -> A on
/// one id (an encoder switching settings and back) a change at *every* switch
/// — a "never seen before" test misses the return to an already-seen A
/// (issue #1186). SPS/VPS do not rotate and use [`ParamSlot::record_current`].
#[derive(Default, Clone)]
struct ParamSlot {
    current: Option<Vec<u8>>,
    by_id: Vec<(u64, Vec<u8>)>,
}

impl ParamSlot {
    /// Fold in one NAL of a type that does **not** rotate (SPS, VPS): any
    /// difference from the current set is a change, so switching A -> B -> A
    /// (a resolution change and back) is reported at every switch.
    fn record_current(&mut self, bytes: &[u8]) -> bool {
        if self.current.as_deref() == Some(bytes) {
            return false;
        }
        self.current = Some(bytes.to_vec());
        true
    }

    /// Fold in one PPS announced for `id`; `true` if that id is new or its
    /// bytes changed (it then becomes the `current` set the config is built
    /// from).
    fn record_pps(&mut self, id: u64, bytes: &[u8]) -> bool {
        match self.by_id.iter_mut().find(|(i, _)| *i == id) {
            Some((_, known)) if known.as_slice() == bytes => return false,
            Some((_, known)) => *known = bytes.to_vec(),
            None => {
                if self.by_id.len() >= MAX_SEEN_PARAMETER_SETS {
                    self.by_id.remove(0);
                }
                self.by_id.push((id, bytes.to_vec()));
            }
        }
        self.current = Some(bytes.to_vec());
        true
    }
}

/// A PPS NAL's rotation slot: its `pic_parameter_set_id` (H.264) or
/// `pps_pic_parameter_set_id` (H.265), widened for the slot table. `u64::MAX`
/// when it does not decode, so a damaged PPS still compares by its bytes as
/// one slot.
///
/// The slot key of a PPS: the whole `pic_parameter_set_id`, which a damaged
/// stream may code above the legal range, and `u64::MAX` when it does not
/// decode.
fn pps_id(codec: Codec, nal: &[u8]) -> u64 {
    broadcast_bitstream::nal::pps_pic_parameter_set_id(nal_codec_of(codec), nal).unwrap_or(u64::MAX)
}

impl ParameterSets {
    /// Fold in `data`'s parameter sets, reporting whether any of them
    /// **changed**: a NAL whose bytes this track has never carried before
    /// (a set that was absent and is now present, a new id, or a replaced
    /// one). A NAL already seen — which is what an encoder repeating its
    /// headers on every keyframe, in any rotation of its PPS/SPS ids, produces
    /// — is not a change.
    fn observe(&mut self, codec: Codec, data: &[u8]) -> bool {
        if !matches!(codec, Codec::H264 | Codec::Hevc) {
            return false;
        }
        let found = broadcast_bitstream::annexb::parameter_sets(nal_codec_of(codec), data);
        let mut changed = false;
        for nal in found.vps() {
            changed |= self.vps.record_current(nal);
        }
        for nal in found.sps() {
            changed |= self.sps.record_current(nal);
        }
        for nal in found.pps() {
            changed |= self.pps.record_pps(pps_id(codec, nal), nal);
        }
        changed
    }
}

/// Record `data`'s parameter sets on `sets`, returning whether any changed.
fn observe_parameter_sets(codec: Codec, data: &[u8], sets: &mut ParameterSets) -> bool {
    sets.observe(codec, data)
}

/// Harvest parameter sets from a damaged H.264/H.265 access unit: count the
/// invalid ones as `InputDegraded` and, while the track is still probing,
/// resolve its config from the valid sets so a lossy start does not wait for
/// the next access unit (issue G1). Damaged slice data is never delivered.
fn harvest_damaged_au(
    stream: &mut StreamState,
    pid: Pid,
    data: &[u8],
    events: &mut VecDeque<DemuxEvent>,
) {
    if !matches!(stream.codec, Codec::H264 | Codec::Hevc) {
        return;
    }
    // A parameter set from a damaged access unit may only seed a track
    // that is still at its very first access unit: a stray damaged fragment
    // later in a stream must not promote a phantom track.
    if stream.probe_aus > 0 || stream.backlog_bytes > 0 {
        return;
    }
    let Ok((pes, _)) = PesPacket::parse_unit(data) else {
        return;
    };
    if pes.payload.is_empty() {
        return;
    }
    let data = pes.payload;

    let track_id = match &stream.track {
        Some(TrackState::Live(live)) => Some(live.track_id),
        _ => None,
    };
    for _ in 0..count_invalid_parameter_sets(stream.codec, data) {
        report_degradation(
            events,
            track_id,
            stream.media_time(),
            InputDegradation::InvalidParameterSet,
            EventProvenance {
                pid: Some(pid),
                packet_index: None,
                program_number: None,
            },
        );
    }
    // Only probing tracks benefit; live tracks are left untouched.
    if !matches!(stream.track, Some(TrackState::Probing { .. })) {
        return;
    }

    let descriptors = stream.descriptors.clone();
    let Some(track) = stream.track.take() else {
        stream.track = None;
        return;
    };
    let new_track = match track {
        TrackState::Probing { mut probe, backlog } => {
            let mut findings = broadcast_bitstream::Findings::new();
            let resolved =
                finalize_probe(stream.codec, &descriptors, &mut probe, data, &mut findings);
            report_parse_findings(events, findings, stream.pes_start_offset, None, None);
            match resolved {
                Some((config, timescale, kind)) => {
                    stream.damaged_promotion = true;
                    TrackState::Parked(Box::new(ParkedTrack {
                        config,
                        timescale,
                        kind,
                        backlog,
                    }))
                }
                None => TrackState::Probing { probe, backlog },
            }
        }
        other => other,
    };
    stream.track = Some(new_track);
}

/// Seed a fresh [`ConfigProbe`] with parameter sets already known for the
/// track, so a re-probe of a single access unit is not blind to an SPS that
/// arrived in an earlier one (r04-W51).
fn seed_probe_parameter_sets(probe: &mut ConfigProbe, sets: &ParameterSets) {
    match probe {
        ConfigProbe::H264 { sps, pps } => {
            sps.clone_from(&sets.sps.current);
            pps.clone_from(&sets.pps.current);
        }
        ConfigProbe::Hevc { vps, sps, pps, .. } => {
            vps.clone_from(&sets.vps.current);
            sps.clone_from(&sets.sps.current);
            pps.clone_from(&sets.pps.current);
        }
        _ => {}
    }
}

/// Feed the newest access unit into a probing [`ConfigProbe`], returning the
/// finished config the moment it becomes recoverable. The caller owns
/// transferring the PID's backlog into [`TrackState::Parked`].
///
/// **Only `latest` is ever scanned.** Every probe below used to walk the whole
/// backlog from the start (`backlog.iter().find_map(..)`) on *every* incoming
/// access unit, with byte-by-byte sync scans inside (r04-W47): a PID whose
/// config never resolves — garbage payload, or an ADTS `sampling_frequency_
/// index` of 13/14 that [`sfi_to_hz`] rejects — grew toward
/// [`TsDemuxLimits::max_probe_backlog_bytes`] while re-scanning it each access unit, costing
/// O(n²) byte probes per PID (≈4 × 10⁹ on a 2 000-PES PID). Scanning only the
/// newest access unit is both what the H.264/HEVC arms already did and
/// sufficient: a codec's config header is repeated in-band often enough that
/// one access unit is representative (a parameter set / frame header / MHAS
/// config arrives within the first access unit or two in any real stream).
fn finalize_probe(
    codec: Codec,
    descriptors: &[u8],
    probe: &mut ConfigProbe,
    latest: &[u8],
    findings: &mut broadcast_bitstream::Findings,
) -> Option<(CodecConfig, Timescale, LiveKind)> {
    // One pass over the newest access unit — the thing the r04-W47 bound is
    // about. Counted here so the H.264/HEVC arms, whose NAL walk has no
    // byte-by-byte sync scanner to count, are covered too.
    record_probe_pass();
    match probe {
        ConfigProbe::Data => {
            let Codec::Data(stream_type) = codec else {
                // Probe/codec mismatch. Unreachable by construction today: a
                // PMT version change that reclassifies a PID's `stream_type`
                // tears the PID down and re-registers it
                // (`StreamingTsDemux::apply_pmt_diff`), which rebuilds the
                // `ConfigProbe` — and the `Carrier` — for the *new* codec,
                // rather than writing `stream.codec` in place under a probe
                // built for the old one.
                //
                // It is not asserted, though. This is a
                // `#![forbid(unsafe_code)]` library parsing untrusted remote
                // broadcast input, so a broken invariant must degrade, never
                // abort the host process: returning `None` simply leaves the
                // PID unresolved, and the existing abandonment paths conclude
                // it — `MAX_PROBE_BACKLOG_BYTES` while running, or `finish()`'s
                // `TrackAbandoned { reason: AbandonReason::ConfigUnrecoverable }`
                // at end of input.
                return None;
            };
            let carriage = data_carriage(stream_type);
            let kind = match carriage {
                DataCarriage::Pes => LiveKind::Data {
                    pending: None,
                    last_duration: 0,
                },
                DataCarriage::Sections => LiveKind::Section,
            };
            Some((
                CodecConfig::Data {
                    identity: crate::ir::DataIdentity::Ts {
                        stream_type,
                        descriptors: descriptors.to_vec(),
                        carriage,
                    },
                },
                VIDEO_TIMESCALE,
                kind,
            ))
        }
        ConfigProbe::H264 { sps, pps } => {
            // Accumulate across access units: a parameter set is often split
            // over one access unit per NAL (an encoder emits SPS and PPS in
            // separate PES packets), and since r04-W47 only the newest access
            // unit is scanned — so the field that held the SPS two access
            // units ago is what carries it forward.
            let found = broadcast_bitstream::annexb::parameter_sets(nal_codec_of(codec), latest);
            if sps.is_none() {
                *sps = found.sps().first().map(|nal| nal.to_vec());
            }
            if pps.is_none() {
                *pps = found.pps().first().map(|nal| nal.to_vec());
            }
            let (sps_bytes, pps_bytes) = (sps.as_ref()?, pps.as_ref()?);
            // Coded dimensions + high-profile chroma/bit-depth from the SPS
            // (ISO/IEC 14496-10 §7.3.2.1.1) — the TS in-band parameter set
            // carries them (0/None if undecodable).
            let info = broadcast_bitstream::sps::decode_avc_sps(sps_bytes).ok();
            let (width, height) = info
                .as_ref()
                .map(|i| {
                    (
                        i.width().min(u16::MAX as u32) as u16,
                        i.height().min(u16::MAX as u32) as u16,
                    )
                })
                .unwrap_or((0, 0));
            let config = broadcast_bitstream::codec_config_ext::avc_config_from_sps_pps(
                alloc::vec![AvcSps::new(sps_bytes.clone())],
                alloc::vec![AvcPps::new(pps_bytes.clone())],
            )
            .ok()?;
            Some((
                CodecConfig::Avc {
                    config,
                    width,
                    height,
                },
                VIDEO_TIMESCALE,
                LiveKind::Video {
                    pending: None,
                    last_duration: 0,
                    codec: VideoCodec::H264,
                    paff: PaffPairing::default(),
                },
            ))
        }
        ConfigProbe::Hevc {
            vps,
            sps,
            pps,
            hdr_sei,
        } => {
            // Accumulated across access units, exactly like the H.264 arm
            // above (r04-W47: only the newest access unit is scanned).
            let found = broadcast_bitstream::annexb::parameter_sets(NalCodec::Hevc, latest);
            if vps.is_none() {
                *vps = found.vps().first().map(|nal| nal.to_vec());
            }
            if sps.is_none() {
                *sps = found.sps().first().map(|nal| nal.to_vec());
            }
            if pps.is_none() {
                *pps = found.pps().first().map(|nal| nal.to_vec());
            }
            for nal in iter_annexb_nals(latest) {
                if nal_unit_type(NalCodec::Hevc, nal) != Some(HEVC_PREFIX_SEI_NUT) {
                    continue;
                }
                let mut have = HdrStaticMetadata::default();
                for kept in hdr_sei.iter() {
                    have.absorb_hevc_sei_nal(kept, findings);
                }
                let mut with = have;
                with.absorb_hevc_sei_nal(nal, findings);
                if with != have
                    && let Ok(Some(declarative)) = with.to_hevc_declarative_sei_nal()
                {
                    hdr_sei.clear();
                    hdr_sei.push(declarative);
                }
            }
            // Decode the SPS for geometry + profile/tier/level/chroma/bit-depth.
            // Without it the hvcC PTL fields cannot be filled — stay probing
            // (never fatal — issue #467). VPS/PPS are optional: whichever have
            // been seen by the time SPS resolves are included (real encoders
            // always bundle VPS+SPS+PPS in the same access unit).
            let sps_bytes = sps.as_ref()?;
            let info = broadcast_bitstream::sps::decode_hevc_sps(sps_bytes).ok()?;
            let width = info.width().min(u16::MAX as u32) as u16;
            let height = info.height().min(u16::MAX as u32) as u16;

            let config = broadcast_bitstream::codec_config_ext::hevc_config_from_sps_pps_vps(
                vps.clone(),
                sps_bytes.clone(),
                pps.clone(),
                hdr_sei.to_vec(),
            )
            .ok()?;
            Some((
                CodecConfig::Hevc {
                    config,
                    width,
                    height,
                },
                VIDEO_TIMESCALE,
                LiveKind::Video {
                    pending: None,
                    last_duration: 0,
                    codec: VideoCodec::Hevc,
                    paff: PaffPairing::default(),
                },
            ))
        }
        ConfigProbe::Vvc { vps, sps, pps } => {
            let found = broadcast_bitstream::annexb::parameter_sets(NalCodec::Vvc, latest);
            if vps.is_none() {
                *vps = found.vps().first().map(|nal| nal.to_vec());
            }
            if sps.is_none() {
                *sps = found.sps().first().map(|nal| nal.to_vec());
            }
            if pps.is_none() {
                *pps = found.pps().first().map(|nal| nal.to_vec());
            }
            let sps_bytes = sps.as_ref()?;
            let info = broadcast_bitstream::sps::decode_vvc_sps(sps_bytes).ok()?;
            let width = info.width().min(u16::MAX as u32) as u16;
            let height = info.height().min(u16::MAX as u32) as u16;
            let config = broadcast_bitstream::codec_config_ext::vvc_config_from_parameter_sets(
                vps.clone(),
                sps_bytes.clone(),
                pps.clone(),
            )
            .ok()?;
            Some((
                CodecConfig::Vvc {
                    config,
                    width,
                    height,
                },
                VIDEO_TIMESCALE,
                LiveKind::Video {
                    pending: None,
                    last_duration: 0,
                    codec: VideoCodec::Vvc,
                    paff: PaffPairing::default(),
                },
            ))
        }
        ConfigProbe::Ac4 => {
            let dsi = ac4_dsi_from_descriptors(descriptors)?;
            let timing = Ac4FrameTiming::from_dsi(&dsi).ok()?;
            let timescale = Timescale::try_new(timing.timescale()).ok()?;
            Some((
                CodecConfig::Ac4 {
                    config: isobmff::ac4::Ac4SpecificBox::new(dsi),
                    channel_count: AC4_CHANNEL_COUNT_UNSPECIFIED,
                    sample_rate: timing.base_sampling_frequency(),
                    sample_size: AUDIO_SAMPLE_SIZE_BITS,
                },
                timescale,
                LiveKind::Audio {
                    sample_rate: timescale,
                    kind: AudioKind::Ac4 {
                        sample_delta: timing.sample_delta(),
                    },
                    anchor: AudioAnchor::default(),
                    padding: GaplessTrim::NONE,
                },
            ))
        }
        ConfigProbe::Mpeg2Video => {
            // Geometry from the first sequence_header() seen in the stream.
            let seq = Mpeg2SeqHeader::find(latest).ok()?;
            let esds = mpeg2_video_esds();
            Some((
                CodecConfig::Mpeg2Video {
                    esds,
                    width: seq.width(),
                    height: seq.height(),
                },
                VIDEO_TIMESCALE,
                LiveKind::Video {
                    pending: None,
                    last_duration: 0,
                    codec: VideoCodec::Mpeg2,
                    paff: PaffPairing::default(),
                },
            ))
        }
        ConfigProbe::MpegAudio { is_mpeg2 } => {
            // Resync within the newest buffered PES payload (issue #638) -- a
            // real broadcast payload is not guaranteed to start on a frame
            // sync.
            let (sync_offset, first) =
                counted_scan(latest, |scan| find_sync::<MpegAudioSync>(latest, scan))?;
            let lame_window = &latest[sync_offset..];
            if broadcast_bitstream::parse_lame_tag(lame_window).is_err() {
                findings.push(broadcast_bitstream::ParseFinding::lame_tag(0));
            }
            let padding = lame_padding(lame_window).unwrap_or(GaplessTrim::NONE);
            let timescale = Timescale::try_new(first.sample_rate()).ok()?;
            let samples_per_frame = first.samples_per_frame();
            Some((
                mpeg_audio_config(&first, *is_mpeg2),
                timescale,
                LiveKind::Audio {
                    sample_rate: timescale,
                    kind: AudioKind::MpegAudio { samples_per_frame },
                    anchor: AudioAnchor::default(),
                    padding,
                },
            ))
        }
        ConfigProbe::Aac => {
            // Resync within the newest buffered PES payload (issue #638) -- a
            // real broadcast payload is not guaranteed to start on a frame
            // sync.
            let (_, first_hdr) = counted_scan(latest, |scan| find_sync::<AdtsSync>(latest, scan))?;
            let asc = AudioSpecificConfig::from_adts_header(&first_hdr);
            let sample_rate =
                SamplingFrequencyIndex::from(first_hdr.sampling_frequency_index()).table_hz()?;
            // ISO/IEC 14496-3 Table 1.19: `channel_configuration` is a
            // configuration *index*, not a count — 7 means eight channels
            // (7.1), and 0 means the mapping is carried in-band by a
            // `program_config_element` in the raw data stream, so no count is
            // derivable from the header at all. Using the raw field as the
            // count reported 7.1 as 7 channels and a PCE-signalled stream as
            // zero (r04-W51, extending W16).
            let channel_count = broadcast_bitstream::aac_asc::aac_channel_count(&asc);
            let esds = EsdsBox::for_stream(
                AUDIO_ES_ID,
                OTI_MPEG4_AUDIO,
                STREAM_TYPE_AUDIO,
                0,
                0,
                Some(asc.try_to_bytes().ok()?),
            );
            let config = CodecConfig::Aac {
                esds,
                channel_count,
                sample_rate,
                sample_size: AUDIO_SAMPLE_SIZE_BITS,
            };
            let config = match crate::AudioMetadata::from_es_info(descriptors).he_aac {
                Some(profile) => config
                    .clone()
                    .with_explicit_he_aac(profile)
                    .unwrap_or(config),
                None => config,
            };
            let core_rate = Timescale::try_new(sample_rate).ok()?;
            let timescale = match config.audio_sample_rate() {
                Some(rate) => Timescale::try_new(rate).ok()?,
                None => core_rate,
            };
            Some((
                config,
                timescale,
                LiveKind::Audio {
                    sample_rate: timescale,
                    kind: AudioKind::Aac,
                    anchor: AudioAnchor {
                        duration_scale: timescale.get() / core_rate.get(),
                        ..AudioAnchor::default()
                    },
                    padding: GaplessTrim::NONE,
                },
            ))
        }
        ConfigProbe::Ac3 => {
            let start = first_sync_offset::<Ac3Sync>(latest)?;
            let info = Ac3SyncframeInfo::from_es(&latest[start..]).ok()?;
            let timescale = Timescale::try_new(info.sample_rate()).ok()?;
            Some((
                ac3_config(&info),
                timescale,
                LiveKind::Audio {
                    sample_rate: timescale,
                    kind: AudioKind::Ac3,
                    anchor: AudioAnchor::default(),
                    padding: GaplessTrim::NONE,
                },
            ))
        }
        ConfigProbe::Eac3 => eac3_probe_result(latest, Eac3Accept::ChainVerified),
        ConfigProbe::Dts => {
            let info = DtsCoreFrameInfo::from_es(latest).ok()?;
            let sample_rate = info.sample_rate();
            let timescale = Timescale::try_new(sample_rate).ok()?;
            let channel_count = info.channels() as u16;
            let config = info.into_ddts();
            Some((
                CodecConfig::Dts {
                    config,
                    codec_fourcc: isobmff::dts::DTSC_FOURCC,
                    channel_count,
                    sample_rate,
                    sample_size: AUDIO_SAMPLE_SIZE_BITS,
                },
                timescale,
                LiveKind::Audio {
                    sample_rate: timescale,
                    kind: AudioKind::Dts,
                    anchor: AudioAnchor::default(),
                    padding: GaplessTrim::NONE,
                },
            ))
        }
        ConfigProbe::MpegH => {
            // Scan the newest access unit's MHAS packets for a
            // PACTYP_MPEGH3DACFG (issue #579) — mirrors the Ac3/Eac3/Dts
            // header scans above, just over MHAS packets instead of a
            // sync-frame header.
            let config_bytes = find_mpegh3da_config(latest)?;
            // ATSC A/342-3 §5.2.2.1 / ISO/IEC 23008-3 §5.3.2: the
            // `mpegh3daConfig()` bitstream's leading byte *is*
            // `mpegh3daProfileLevelIndication` — the same value the
            // `MHADecoderConfigurationRecord` duplicates as its own field.
            if config_bytes.len() > MPEGH_CONFIG_LEN_MAX {
                return None;
            }
            let profile_level_indication = *config_bytes.first()?;
            let config = MHADecoderConfigurationRecord::new(
                profile_level_indication,
                MPEGH_REFERENCE_CHANNEL_LAYOUT_UNSPECIFIED,
                config_bytes.to_vec(),
            );
            Some((
                CodecConfig::MpegH {
                    config,
                    channel_count: MPEGH_CHANNEL_COUNT_UNSPECIFIED,
                    sample_rate: MPEGH_SAMPLE_RATE_UNSPECIFIED,
                    sample_size: AUDIO_SAMPLE_SIZE_BITS,
                },
                VIDEO_TIMESCALE,
                LiveKind::MpegH {
                    pending: None,
                    last_duration: 0,
                },
            ))
        }
    }
}

/// [`TsDemuxLimits::max_probe_backlog_bytes`] tripped for `pid` (issue B8): free the
/// backlog, signal the loss, and permanently abandon this PID's probe —
/// [`StreamingTsDemux::try_promote_ready`] treats [`TrackState::Abandoned`]
/// as resolved-without-promotion on its next pass, exactly like
/// [`StreamingTsDemux::finish`]'s own end-of-input conclusion. Emits
/// [`DemuxEvent::TrackAbandoned`] with [`AbandonReason::BudgetExceeded`]
/// (issue #774) — this PID never reached `Live`, so no `track_id` exists to
/// report; this replaces the mis-typed [`DemuxEvent::Discontinuity`] this
/// path used to emit (a budget overflow is an abandonment, not a
/// discontinuity — no track survives it to "continue" from).
fn abandon_backlog(
    stream: &mut StreamState,
    pid: Pid,
    events: &mut VecDeque<DemuxEvent>,
) -> TrackState {
    stream.backlog_bytes = 0;
    events.push_back(DemuxEvent::TrackAbandoned {
        track_id: None,
        reason: AbandonReason::BudgetExceeded,
        provenance: EventProvenance {
            pid: Some(pid),
            packet_index: None,
            program_number: None,
        },
    });
    events.push_back(DemuxEvent::damage(Damage::new(
        DamageKind::TrackDropped,
        Severity::Degraded,
        "elementary stream",
    )));
    TrackState::Abandoned
}

