use super::*;
/// The `what` of the [`DemuxEvent::Damage`] report for a `padding_stream` PES
/// (ISO/IEC 13818-1 Table 2-22, `stream_id` 0xBE) dropped by the demuxer: it
/// carries stuffing, not elementary-stream data (issue #5037).
pub(super) const PADDING_STREAM_PES: &str = "padding_stream PES";
/// Feeds one TS payload to a PID's `Carrier::Pes` assembler with the
/// caller-supplied `max_pes_unit_bytes` enforced (issue #663 P5.2; the bound
/// moved from a library constant to a caller field in #4146). The assembler
/// is handed the packet's continuity (`continuity_counter` and
/// `discontinuity_indicator`, ISO/IEC 13818-1 §2.4.3.3): it discards a unit
/// a continuity gap caught, never splicing two PES across lost packets, and
/// closes a bounded PES at its stated length. Every completed PES is
/// returned (a PUSI can close the previous PES and complete a new bounded
/// one in the same payload), and every loss the assembler took is reported:
/// `DamageKind::LimitReached` as the [`DiscontinuityKind::BudgetExceeded`]
/// event and its damage report beside it, any other loss as a
/// [`DemuxEvent::Damage`] naming it.
pub(super) fn feed_pes_bounded(
    stream: &mut StreamState,
    pid: Pid,
    pusi: bool,
    payload: &[u8],
    continuity: Option<Continuity>,
    max_pes_unit_bytes: NonZeroUsize,
    epoch: &mut ProgramEpoch,
    events: &mut VecDeque<DemuxEvent>,
) -> Result<Vec<Vec<u8>>> {
    if !matches!(stream.carrier, Carrier::Pes(_)) {
        return Ok(Vec::new());
    }
    stream.note_pes_bytes(pusi, payload)?;
    let (completed, lost, damages) = {
        let Carrier::Pes(assembler) = &mut stream.carrier else {
            return Ok(Vec::new());
        };
        let _ = max_pes_unit_bytes;
        assembler.feed(pusi, payload, continuity);
        let mut completed = Vec::new();
        while let Some(unit) = assembler.pop() {
            completed.push(unit);
        }
        let mut lost = Vec::new();
        while let Some(unit) = assembler.pop_lost() {
            lost.push(unit);
        }
        (completed, lost, assembler.take_damage())
    };
    // A damaged unit (a continuity gap caught it) is salvaged frame by frame
    // on an AC-3 / E-AC-3 track under either policy (#5053): its CRC-verified
    // syncframes are delivered, the broken ones dropped and reported. Any
    // other codec still drops it whole, but its bytes still go through the
    // parameter-set harvest so a probing H.264/HEVC track is announced from
    // the first access unit's sets (issue G1).
    for unit in lost {
        let handled = deliver_salvaged_unit(stream, pid, None, &unit, epoch, events)?;
        if !handled {
            harvest_damaged_au(stream, pid, &unit, events);
        }
    }
    let mut over_cap = None;
    let mut unit_dropped = false;
    for loss in damages {
        let bytes = usize::try_from(loss.location().count().unwrap_or(0)).unwrap_or(0);
        let range = Some(ByteRange::new(
            stream.pes_start_offset,
            u64::try_from(bytes).unwrap_or(u64::MAX),
        ));
        events.push_back(DemuxEvent::damage(stream.damage(
            loss.kind(),
            loss.severity(),
            loss.what(),
            range,
        )));
        if loss.kind() == DamageKind::LimitReached {
            over_cap = Some(bytes);
        } else if loss.kind() == DamageKind::MediaUnitDropped {
            unit_dropped = true;
        }
    }
    if unit_dropped {
        stream.note_unit_dropped();
        clear_audio_carry(stream, events)?;
    }
    if let Some(dropped) = over_cap {
        stream.note_unit_dropped();
        clear_audio_carry(stream, events)?;
        report_pes_budget(stream, pid, dropped, events);
    }
    Ok(completed)
}

/// Report a PES unit dropped for the caller's byte budget: the
/// [`DiscontinuityKind::BudgetExceeded`] a consumer resyncs on and the
/// [`DamageKind::LimitReached`] beside it.
pub(super) fn report_pes_budget(
    stream: &StreamState,
    pid: Pid,
    dropped_bytes: usize,
    events: &mut VecDeque<DemuxEvent>,
) {
    let track = match stream.track.as_ref() {
        Some(TrackState::Live(live)) => Some(live.track_id),
        _ => None,
    };
    let dropped = u64::try_from(dropped_bytes).unwrap_or(u64::MAX);
    events.push_back(DemuxEvent::discontinuity(
        track,
        DiscontinuityKind::BudgetExceeded { bytes: dropped },
        EventProvenance {
            pid: Some(pid),
            packet_index: None,
            program_number: None,
        },
    ));
    events.push_back(DemuxEvent::damage(stream.damage(
        DamageKind::LimitReached,
        Severity::Degraded,
        "PES packet",
        Some(ByteRange::new(stream.pes_start_offset, dropped)),
    )));
}

/// A [`DamageKind::LimitReached`] report for something a caller-supplied
/// count refused to track.
pub(super) fn limit_reached(what: &'static str) -> DemuxEvent {
    DemuxEvent::damage(Damage::new(
        DamageKind::LimitReached,
        Severity::Degraded,
        what,
    ))
}

/// Count `stream`'s PES buffer allocation into `total` and, when the total
/// passes `limit`, drop this PID's in-progress unit: the buffer is the one
/// that just grew, and the PID resynchronises at its next PUSI.
pub(super) fn account_pes_held(
    stream: &mut StreamState,
    pid: Pid,
    total: &mut usize,
    limit: usize,
    events: &mut VecDeque<DemuxEvent>,
) {
    let Carrier::Pes(assembler) = &mut stream.carrier else {
        return;
    };
    let held = assembler.capacity();
    *total = total.saturating_sub(stream.pes_held).saturating_add(held);
    stream.pes_held = held;
    if *total <= limit {
        return;
    }
    let _ = assembler.flush();
    *total = total.saturating_sub(stream.pes_held);
    stream.pes_held = 0;
    stream.pes_assembly = PesAssembly::Damaged;
    report_pes_budget(stream, pid, held, events);
}

/// Resolve a completed PES packet's `(pts, dts)` and drive it through
/// [`advance_track`] (parked/probing) or [`push_live_au`] (already live).
///
/// A PES packet may legally carry neither PTS nor DTS (`PTS_DTS_flags ==
/// '00'`, ISO/IEC 13818-1 §2.4.3.7) — the 2.7.4 constraint only requires them
/// periodically. Such an access unit is interpolated *forward* from the
/// previous one by [`StreamState::frame_period`] (the measured spacing
/// between the last two stamped access units), rather than being handed the
/// previous stamps verbatim: an identical `dts` pair gave the earlier of the
/// two access units `duration = 0` and made the next stamped one absorb the
/// whole gap (r04-W48). The T-STD permits exactly this derivation —
/// "Decoding times tdn(j + 1), tdn(j + 2),... of access units without encoded
/// DTS or PTS fields which directly follow access unit j may be derived from
/// information in the elementary stream" (§2.4.2.6).
///
/// With no measured period yet (fewer than two stamped access units seen) the
/// previous stamps are reused, exactly as before — there is nothing to
/// interpolate from, and inventing a frame rate would fabricate a timeline.
pub(super) fn on_completed_pes(
    stream: &mut StreamState,
    pid: Pid,
    unit_start: Option<ByteRange>,
    pes_bytes: &bytes::Bytes,
    epoch: &mut ProgramEpoch,
    events: &mut VecDeque<DemuxEvent>,
) -> Result<()> {
    let Ok((pes, truncation)) = PesPacket::parse_unit(pes_bytes) else {
        let range = unit_start.map(|start| {
            ByteRange::new(
                start.offset(),
                u64::try_from(pes_bytes.len()).unwrap_or(u64::MAX),
            )
        });
        events.push_back(DemuxEvent::damage(stream.damage(
            DamageKind::MediaUnitDropped,
            Severity::Degraded,
            "PES packet",
            range,
        )));
        return Ok(());
    };
    // A `padding_stream` PES (ISO/IEC 13818-1 §2.4.3.7, Table 2-22,
    // stream_id 0xBE) carries stuffing bytes, not elementary-stream data: it
    // is dropped here, ahead of the timeline arithmetic and the sample path,
    // so it is never delivered (issue #5037). The bytes after its length field
    // are `PES_packet_data_byte` stuffing, not a payload and not lost content:
    // reported once as `MetadataSkipped` (informational), not as dropped
    // media.
    if pes.stream_id.is_padding_stream() {
        let range = unit_start.map(|start| {
            ByteRange::new(
                start.offset(),
                u64::try_from(pes_bytes.len()).unwrap_or(u64::MAX),
            )
        });
        events.push_back(DemuxEvent::damage(stream.damage(
            DamageKind::MetadataSkipped,
            Severity::Informational,
            PADDING_STREAM_PES,
            range,
        )));
        return Ok(());
    }
    // A unit that ended before its declared `PES_packet_length` is a normal
    // stream join, not lost data: report it so a consumer notices, but keep
    // the samples exactly as received.
    if let Some(short) = truncation {
        stream.report(
            events,
            InputDegradation::PesUnitTruncated {
                declared: short.declared,
                available: short.available,
            },
            EventProvenance {
                pid: Some(pid),
                packet_index: None,
                program_number: None,
            },
        );
    }
    if pes.payload.is_empty() {
        return Ok(());
    }
    // `(pts, dts)` this access unit resolved, and whether either came off the
    // wire — the only values that may update the measured frame period.
    let (pts, dts, stamped) = match pes.header.as_ref() {
        Some(h) => {
            let hp = h.pts.map(|p| p.ticks());
            let hd = h.dts.map(|d| d.ticks());
            match (hp, hd) {
                // Both present (PTS_DTS_flags '11').
                (Some(p), Some(d)) => (p, d, true),
                // PTS only ('10'): DTS defaults to PTS, and the pair is a
                // real observation of the clock.
                (Some(p), None) => (p, p, true),
                // DTS only is not a legal wire combination, but a PES parsed
                // from a stream that set only `DTS` (or an in-band PES the
                // assembler synthesised) still yields one — treat it as
                // stamped, with PTS defaulting to DTS.
                (None, Some(d)) => (d, d, true),
                // Neither: interpolate (§2.4.2.6). Never a clock observation.
                (None, None) => (0, 0, false),
            }
        }
        None => (0, 0, false),
    };
    let (pts, dts) = if stamped {
        // The span to the previous stamped access unit covers one period per
        // access unit between them (`units_since_stamped` counts the *other*
        // units, plus one for this one) — what §2.4.3.7's periodic-only
        // requirement makes the raw difference over-count by.
        //
        // The first stamp after a rebase spans the discontinuity itself, so its
        // "period" is meaningless: the estimate is left alone in that case.
        // Both the interpolation period and the rebase step come from this one
        // measurement, behind one validity gate — only a small forward step is
        // evidence of the stream's own cadence, so a gap or a clock jump cannot
        // become either.
        if let Some(prev) = stream.last_stamped_dts
            && !stream.pending_rebase
        {
            let span = broadcast_common::clock33::wrapping_forward_distance(prev, dts);
            let periods = stream.units_since_stamped.saturating_add(1);
            let period = span / periods;
            // Feed the window with every *plausible* step and take the median:
            // a single late access unit (or one short gap inside the window)
            // then cannot become "the frame period", which is what a
            // last-observation estimate did. An implausible step is not
            // evidence of cadence at all, so it is not recorded.
            if period > 0 && period <= MAX_FRAME_PERIOD_TICKS {
                stream.recent_steps.push(period);
                let median = stream.recent_steps.median();
                stream.frame_period = Some(median);
                stream.last_frame_period = median as i128;
            }
        }
        stream.last_stamped_dts = Some(dts);
        stream.units_since_stamped = 0;
        stream.fallback = (pts, dts);
        stream.has_any = true;
        (pts, dts)
    } else if stream.has_any {
        // Unstamped: continue the timeline one measured frame period past the
        // previous access unit. Until a period has been measured (the first
        // stamped pair may not have arrived yet) the previous stamps are
        // reused, exactly as before this fix — there is nothing to
        // interpolate from, and inventing a frame rate would fabricate a
        // timeline.
        let step = stream.frame_period.unwrap_or(0);
        stream.units_since_stamped = stream.units_since_stamped.saturating_add(1);
        let pts = broadcast_common::clock33::add(stream.fallback.0, step);
        let dts = broadcast_common::clock33::add(stream.fallback.1, step);
        stream.fallback = (pts, dts);
        (pts, dts)
    } else {
        // First access unit on this PID carries no timing at all: nothing to
        // anchor to. The `(0, 0)` returned is a placeholder, marked
        // `DtsSource::Unanchored` below (`WrapState` already treats a leading
        // zero as "no genuine value yet"; a data track delivers the unit
        // untimed) — and it must **not** seed the timeline,
        // because a `(0, 0)` anchor would make the first *stamped* access unit
        // look like a jump of however far the real clock is from zero, and that
        // inflated span would become both the interpolation period and the
        // rebase step. `has_any` stays false, so the next stamped access unit
        // anchors from the wire clock, and `units_since_stamped` still counts
        // this one so a later measurement divides by the right count.
        stream.units_since_stamped = stream.units_since_stamped.saturating_add(1);
        (0, 0)
    };
    let mut lifted = false;
    let mut last_emitted = 0i128;
    if stream.pending_rebase {
        // The first stamp of the new time base lifts the whole timeline by
        // whatever the jump backwards would have been, so decode order stays
        // monotonic across the discontinuity (r04-W50). The indicator may
        // arrive while the *old* base's last unit is still completing, in which
        // case this call is a no-op and the wait continues.
        last_emitted = stream
            .wrap
            .prev_dts_uw
            .saturating_add(stream.wrap.discontinuity_offset);
        let verdict = stream
            .wrap
            .rebase_at_discontinuity(dts, stream.last_frame_period, epoch);
        stream.pending_rebase = verdict == DiscontinuityVerdict::Forward;
        lifted = verdict == DiscontinuityVerdict::Lifted;
    }
    let (pts_uw, dts_uw) = stream.wrap.push(pts, dts, epoch);
    if lifted && let Some(track_id) = stream.live_track() {
        // A rebased time base is a repaired timeline, which the best-effort
        // rule requires publishing beside the break itself (the `Signalled`
        // discontinuity already reported that at the indicator; issue #4196).
        let provenance = EventProvenance {
            pid: Some(pid),
            packet_index: Some(stream.pes_start_offset / TS_PACKET_BYTES),
            program_number: None,
        };
        events.push_back(DemuxEvent::damage(timeline_repair_damage(
            track_id,
            video_step(last_emitted, dts_uw),
            to_ticks(dts_uw),
            provenance,
        )));
    }
    let dts_source = if !stamped && !stream.has_any {
        DtsSource::Unanchored
    } else if !stamped {
        DtsSource::Interpolated
    } else if epoch
        .last_pcr_90k
        .is_some_and(|pcr_base| dts_behind_program_clock(dts, pcr_base))
    {
        DtsSource::TrackLocal
    } else {
        DtsSource::Wire
    };
    if let Some(TrackState::Live(live)) = stream.track.as_mut()
        && let LiveKind::Audio { anchor, .. } = &mut live.kind
    {
        anchor.clock_lead = epoch
            .last_pcr_90k
            .filter(|_| stamped)
            .map(|pcr| broadcast_common::clock33::signed_distance(pcr, dts));
    }
    let payload = view_of(pes_bytes, pes.payload);
    advance_track(stream, pid, &payload, pts_uw, dts_uw, dts_source, events)
}

/// Drive one reassembled PSI/private section through [`advance_track`]
/// (issue #576) — sections carry no PTS/DTS at all, so `pts_uw`/`dts_uw` are
/// dummy zeros (never read by [`LiveKind::Section`]'s immediate-emit push).
pub(super) fn on_completed_section(
    stream: &mut StreamState,
    pid: Pid,
    section: &bytes::Bytes,
    events: &mut VecDeque<DemuxEvent>,
) -> Result<()> {
    if section.is_empty() {
        return Ok(());
    }
    advance_track(stream, pid, section, 0, 0, DtsSource::Interpolated, events)
}

/// [`DemuxEvent`] moved to `crate::ir::event` (media plane step 2e: it is
/// not TS-only — [`crate::flv_stream::StreamingFlvDemux`] emits it too).
/// Re-exported from this path so `transmux::ts_demux::DemuxEvent` keeps
/// resolving unchanged.
pub use crate::ir::{DemuxEvent, DiscontinuityKind, EventProvenance, InputDegradation};
