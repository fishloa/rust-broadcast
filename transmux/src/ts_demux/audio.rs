use super::*;
pub(super) fn scale_plan_durations(plan: &mut Option<AudioPlan<'_>>, scale: u32) {
    if scale > 1
        && let Some(p) = plan
    {
        for f in &mut p.frames {
            f.duration = f.duration.saturating_mul(scale);
        }
    }
}

/// One audio frame resolved by [`plan_audio_frames`].
pub(super) struct PlannedFrame<'a> {
    /// Sample bytes to emit; `None` for a frame with no payload after its
    /// header (still advances the cursor by its duration).
    pub(super) data: Option<alloc::borrow::Cow<'a, [u8]>>,
    /// Intrinsic duration in track-timescale ticks (= samples).
    pub(super) duration: u32,
    /// The frame *began* in the carried bytes, i.e. in the previous PES.
    pub(super) from_carry: bool,
    /// Offset in the planned buffer where the frame (with any E-AC-3 dependent
    /// substreams folded into it) starts.
    pub(super) start: usize,
    /// Offset in the planned buffer one past the frame's last byte.
    pub(super) end: usize,
}

/// The frames cut from `carry ++ payload`, plus what to carry forward.
pub(super) struct AudioPlan<'a> {
    pub(super) frames: Vec<PlannedFrame<'a>>,
    /// Unfinished tail to carry into the next PES payload.
    pub(super) tail: &'a [u8],
    /// Some frame (or the start of the tail) *commenced* in this payload —
    /// only then does this PES's wire PTS describe a frame boundary
    /// (ISO/IEC 13818-1 §2.4.3.7: the PTS is of the first access unit that
    /// *commences* in the PES packet).
    pub(super) commences: bool,
    /// `false` when a non-empty carry did not join cleanly onto this payload
    /// (the carried bytes were not really a frame start, or the frame they
    /// began is not followed by another valid header): the caller drops the
    /// carry and plans the payload alone.
    pub(super) carry_ok: bool,
}

pub(super) fn plan_with<'a, F: FrameSync>(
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
pub(super) fn plan_audio_frames<'a>(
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
pub(super) fn carried_frame_remainder(live: &LiveTrack, data: &[u8]) -> usize {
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
pub(super) fn clear_audio_carry(
    stream: &mut StreamState,
    events: &mut VecDeque<DemuxEvent>,
) -> Result<()> {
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
pub(super) fn view_of(buffer: &bytes::Bytes, slice: &[u8]) -> bytes::Bytes {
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
pub(super) fn shared_frame(
    joined: &bytes::Bytes,
    payload: &bytes::Bytes,
    frame: &[u8],
) -> bytes::Bytes {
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
/// Whether every syncframe in `bytes` (a planned frame: one AC-3 syncframe,
/// or an E-AC-3 access unit of an independent syncframe with its dependent
/// substreams folded in) passes its own `crc2` check (ETSI TS 102 366
/// §4.4.5.2 / §E.2.2).
fn syncframes_crc_ok(kind: &AudioKind, bytes: &[u8]) -> bool {
    match kind {
        AudioKind::Ac3 => ac3_frame_crc_ok(bytes),
        AudioKind::Eac3 => {
            let mut rest = bytes;
            if rest.is_empty() {
                return false;
            }
            while !rest.is_empty() {
                let SyncParse::Frame(_, len) = Eac3Sync::parse(rest) else {
                    return false;
                };
                if len == 0 || len > rest.len() || !eac3_frame_crc_ok(&rest[..len]) {
                    return false;
                }
                rest = &rest[len..];
            }
            true
        }
        _ => true,
    }
}

/// Drop every AC-3 / E-AC-3 syncframe of `plan` whose own CRC fails
/// (ETSI TS 102 366 §4.4.5.2 / §E.2.2, algorithm §6.10.1), recording one
/// [`ParseFinding::audio_frame_header`] at its offset for each and returning
/// the track ticks the dropped frames' durations sum to (for the cursor).
///
/// Only the two frame-CRC families are filtered; another codec's plan is
/// left alone. `data` is the buffer the plan was cut from (the carried bytes
/// joined to the payload).
fn filter_crc_frames(
    kind: &AudioKind,
    data: &[u8],
    plan: &mut Option<AudioPlan<'_>>,
    findings: &mut broadcast_bitstream::Findings,
) -> u64 {
    if !matches!(kind, AudioKind::Ac3 | AudioKind::Eac3) {
        return 0;
    }
    let Some(p) = plan else {
        return 0;
    };
    let mut dropped_ticks = 0u64;
    let mut kept: Vec<PlannedFrame<'_>> = Vec::with_capacity(p.frames.len());
    for frame in p.frames.drain(..) {
        let ok = data
            .get(frame.start..frame.end)
            .is_some_and(|bytes| syncframes_crc_ok(kind, bytes));
        if ok {
            kept.push(frame);
        } else {
            findings.push(broadcast_bitstream::ParseFinding::audio_frame_header(
                frame.start,
            ));
            dropped_ticks = dropped_ticks.saturating_add(u64::from(frame.duration));
        }
    }
    p.frames = kept;
    dropped_ticks
}

pub(super) fn emit_audio_au(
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
    let (shared, mut carry_len): (bytes::Bytes, usize) = if carry.is_empty() {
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
    // AC-3 / E-AC-3 syncframes each carry their own CRC (ETSI TS 102 366
    // §4.4.5.2 / §E.2.2, algorithm §6.10.1): a frame that fails it is corrupt
    // (or a false syncword inside coded data) and is never delivered, under
    // either unit-loss policy — a decoder cannot conceal a corrupt audio
    // frame the way it conceals a damaged video slice. It is dropped and
    // reported, and the cursor advances over its span like a lost unit's
    // (a loss is not a timeline break).
    let mut dropped_ticks = filter_crc_frames(kind, data, &mut plan, &mut findings);
    // A carried frame that failed its CRC check (or a unit whose frames are
    // all corrupt) is no reliable join: plan this payload alone, so a
    // corrupt tail of the previous unit cannot swallow a verified frame of
    // this one.
    if dropped_ticks > 0 && carry_len > 0 && matches!(kind, AudioKind::Ac3 | AudioKind::Eac3) {
        plan = plan_audio_frames(kind, au_data, 0, &mut findings);
        dropped_ticks = filter_crc_frames(kind, au_data, &mut plan, &mut findings);
        carry_len = 0;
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
    if dropped_ticks > 0 {
        let dropped = dropped_ticks.saturating_mul(u64::from(anchor.duration_scale.max(1)));
        let gap = (i128::from(dropped) * i128::from(VIDEO_TIMESCALE.get()))
            / i128::from(sample_rate.get());
        anchor.loss_ticks_90k = anchor
            .loss_ticks_90k
            .saturating_add(i64::try_from(gap).unwrap_or(i64::MAX));
    }
    scale_plan_durations(&mut plan, anchor.duration_scale);
    let lead_ticks: i64 = plan.as_ref().map_or(0, |p| {
        p.frames
            .iter()
            .filter(|f| f.from_carry)
            .map(|f| f.duration as i64)
            .sum()
    });
    let seed = anchor.seed;
    // One damaged PES unit (dropped whole, or a syncframe lost with the bytes
    // it took) leaves a silent gap in the audio timeline: the track keeps its
    // frame-exact cursor across it, and the next access unit's wire stamp
    // sits ahead of the cursor by the gap's span. That is a loss, not a
    // timeline break: the cursor resumes at the wire stamp (so the following
    // frames stay on the wire timeline) without a `TimelineRepaired` report
    // (the loss already has its own `Damage` report).
    let loss_gap_90k = i128::from(anchor.loss_ticks_90k);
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
    // A damaged unit may have left a silent gap: if the wire stamp sits
    // exactly one such gap past where this access unit would have been,
    // that is the loss, not a timeline break.
    let mut loss_gap = 0i64;
    if fresh_anchor
        && loss_gap_90k > 0
        && let Some(expected) = expected_dts_uw
        && (dts_uw - (expected + loss_gap_90k)).abs()
            <= audio_discontinuity_threshold_90k(sample_rate)
    {
        loss_gap = loss_gap_90k as i64;
        expected_dts_uw = None;
    }
    anchor.loss_ticks_90k = 0;
    // No frame commences in this payload (it only finishes the carried one):
    // its wire stamp, if any, does not describe a frame boundary, so it is
    // no evidence of a discontinuity.
    if seed.is_some() && plan.as_ref().is_some_and(|p| !p.commences) {
        fresh_anchor = false;
    }
    // The cursor resumes at the wire stamp for a loss gap, like a re-anchor,
    // with the carried frame(s) still placed `lead` before it.
    let resume_at_wire = fresh_anchor || loss_gap > 0;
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
    let (dts0, pts0) = match (resume_at_wire, &seed) {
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
    let (anchor_dts_uw, anchor_pts_uw, ticks_since_anchor) = match (resume_at_wire, &seed) {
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
    } else if let Some(plan) = &plan
        && dropped_ticks == 0
    {
        // A unit that lost a frame to its CRC check carries nothing forward:
        // its tail is the corrupt frame's own (or a partial) and cannot be
        // joined to the next unit.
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
pub(super) fn flush_audio_carry(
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
pub(super) fn eac3_has_dependent_substreams(config: &CodecConfig) -> bool {
    matches!(config, CodecConfig::Eac3 { config, .. }
        if config.substreams.iter().any(|s| s.num_dep_sub > 0 || s.chan_loc.is_some()))
}
