use super::*;
/// A scrambled payload on a PES-carried PID is ciphertext: report it, drop it,
/// and mark the unit in progress damaged. A scrambled `payload_unit_start`
/// still ends the previous unit, which is judged by the usual intactness rule.
pub(super) fn drop_scrambled_payload(
    stream: &mut StreamState,
    pid: Pid,
    pusi: bool,
    packet_index: u64,
    epoch: &mut ProgramEpoch,
    policy: UnitLossPolicy,
    events: &mut VecDeque<DemuxEvent>,
) -> Result<()> {
    let track = match &stream.track {
        Some(TrackState::Live(live)) => Some(live.track_id),
        _ => None,
    };
    report_degradation(
        events,
        track,
        stream.media_time(),
        InputDegradation::Scrambled,
        EventProvenance {
            pid: Some(pid),
            packet_index: Some(packet_index),
            program_number: None,
        },
    );
    if let Carrier::Section(reasm) = &mut stream.carrier {
        *reasm = SectionReassembler::default();
    }
    if pusi {
        flush_stream_pes_tail(pid, stream, epoch, policy, events)?;
        stream.unit_drop_counted = false;
    } else if let Carrier::Pes(assembler) = &mut stream.carrier
        && let Some(bytes) = assembler.flush()
        && matches!(stream.codec, Codec::H264 | Codec::Hevc)
    {
        harvest_damaged_au(stream, pid, &bytes, events);
    }
    stream.pes_assembly = PesAssembly::Damaged;
    stream.note_unit_dropped();
    stream.last_payload_full = false;
    clear_audio_carry(stream, events)?;
    Ok(())
}

/// One report for a declared PID that never yielded an intact unit: it has
/// dropped units and no track. A PID whose track resolved says nothing.
pub(super) fn report_never_intact(
    pid: Pid,
    stream_type: Option<u8>,
    stream: &mut StreamState,
    events: &mut VecDeque<DemuxEvent>,
) {
    let configured = matches!(stream.track, Some(TrackState::Live(_)));
    if configured || stream.units_dropped == 0 || stream.never_intact_reported {
        return;
    }
    stream.never_intact_reported = true;
    report_degradation(
        events,
        None,
        None,
        InputDegradation::StreamNeverIntact {
            stream_type,
            units_dropped: stream.units_dropped,
        },
        EventProvenance {
            pid: Some(pid),
            packet_index: None,
            program_number: None,
        },
    );
}

/// Complete one PID's buffered PES payload at end of a timeline.
pub(super) fn flush_stream_pes_tail(
    pid: Pid,
    stream: &mut StreamState,
    epoch: &mut ProgramEpoch,
    policy: UnitLossPolicy,
    events: &mut VecDeque<DemuxEvent>,
) -> Result<()> {
    // Only a PES assembler has a trailing partial payload to flush; a trailing
    // partial (incomplete) section is genuinely undecodable and is simply
    // dropped by `SectionReassembler` itself.
    let (completed, lost, flushed_damages) = match &mut stream.carrier {
        Carrier::Pes(assembler) => {
            let completed = assembler.flush();
            let mut lost = Vec::new();
            while let Some(unit) = assembler.pop_lost() {
                lost.push(unit);
            }
            (completed, lost, assembler.take_damage())
        }
        Carrier::Section(_) => (None, Vec::new(), Vec::new()),
    };
    // A bounded unit short at end of stream, handed out through `pop_lost`
    // (OnGap::HandOut), is salvaged like any other damaged unit (#5053).
    for unit in lost {
        let handled = deliver_salvaged_unit(stream, pid, None, &unit, epoch, events)?;
        if !handled {
            harvest_damaged_au(stream, pid, &unit, events);
        }
    }
    for damage in flushed_damages {
        let bytes = usize::try_from(damage.location().count().unwrap_or(0)).unwrap_or(0);
        let range = Some(ByteRange::new(
            stream.pes_start_offset,
            u64::try_from(bytes).unwrap_or(u64::MAX),
        ));
        events.push_back(DemuxEvent::damage(stream.damage(
            damage.kind(),
            damage.severity(),
            damage.what(),
            range,
        )));
        if damage.kind() == DamageKind::MediaUnitDropped {
            stream.note_unit_dropped();
        }
    }
    if let Some(completed) = completed {
        // The same two-part intactness rule the mid-stream path uses
        // (r04-W49): the CC mark, *and* — for a bounded PES — the declared
        // length actually having arrived. A trailing PES that stopped short of
        // what its own header declared is truncated, and flushing it at end of
        // input would deliver that truncation as if it were complete.
        let short_of_declared = stream.pes_declared_len > 0
            && completed.len() < PES_LENGTH_FIELD_END + stream.pes_declared_len as usize;
        let deliver = policy == UnitLossPolicy::DeliverFlagged;
        let damaged_unit = stream.unit_lost || short_of_declared;
        stream.unit_lost = false;
        if matches!(stream.pes_assembly, PesAssembly::Whole) && (deliver || !damaged_unit) {
            let unit_start = Some(ByteRange::new(stream.pes_start_offset, 0));
            stream.unit_damaged = deliver && damaged_unit;
            if stream.unit_damaged {
                events.push_back(DemuxEvent::damage(stream.damage(
                    DamageKind::MediaUnitDamaged,
                    Severity::Degraded,
                    "PES unit that lost packets or ended short of its declared length",
                    unit_start,
                )));
            }
            let delivered = on_completed_pes(
                stream,
                pid,
                unit_start,
                &bytes::Bytes::from(completed),
                epoch,
                events,
            );
            stream.unit_damaged = false;
            delivered?;
        } else {
            // An AC-3 / E-AC-3 unit is salvaged frame by frame under either
            // policy (#5053): its CRC-verified syncframes are delivered, the
            // broken ones dropped and reported.
            let unit_start = Some(ByteRange::new(stream.pes_start_offset, 0));
            let salvaged =
                deliver_salvaged_unit(stream, pid, unit_start, &completed, epoch, events)?;
            if !salvaged {
                let range = ByteRange::new(
                    stream.pes_start_offset,
                    u64::try_from(completed.len()).unwrap_or(u64::MAX),
                );
                events.push_back(DemuxEvent::damage(stream.damage(
                    DamageKind::MediaUnitDropped,
                    Severity::Degraded,
                    "PES packet",
                    Some(range),
                )));
                stream.note_unit_dropped();
                if matches!(stream.codec, Codec::H264 | Codec::Hevc) {
                    harvest_damaged_au(stream, pid, &completed, events);
                }
            }
        }
    }
    Ok(())
}

/// Emit one PID's one-behind pending sample and held audio carry.
pub(super) fn flush_stream_live_tail(
    pid: Pid,
    stream: &mut StreamState,
    events: &mut VecDeque<DemuxEvent>,
) -> Result<()> {
    if let Some(TrackState::Live(live)) = &mut stream.track {
        let provenance = EventProvenance {
            pid: Some(pid),
            packet_index: None,
            program_number: None,
        };
        match &mut live.kind {
            LiveKind::Video {
                pending,
                last_duration,
                ..
            } => {
                flush_one_behind(pending, *last_duration, live.track_id, provenance, events);
            }
            LiveKind::Data {
                pending,
                last_duration,
            }
            | LiveKind::MpegH {
                pending,
                last_duration,
            } => {
                flush_one_behind(pending, *last_duration, live.track_id, provenance, events);
            }
            LiveKind::Audio { kind, anchor, .. } => {
                flush_audio_carry(kind, anchor, live.track_id, events)?;
            }
            LiveKind::Section => {}
        }
    }
    Ok(())
}

/// [`Stage`] adoption (media plane step 2e): a thin, honest delegation to the
/// inherent [`feed`](StreamingTsDemux::feed)/[`poll_event`
/// ](StreamingTsDemux::poll_event)/[`finish`](StreamingTsDemux::finish) —
/// every existing inherent method keeps working unchanged; this trait impl is
/// an additional, uniform way to drive the same engine, not a replacement.
///
/// `StreamingTsDemux` never needs deadline-driven work: it only ever produces
/// output in reaction to `feed`/`finish`, so `next_deadline` is always `None`
/// and `on_deadline` is a no-op.
impl Stage for StreamingTsDemux {
    type In<'a> = &'a [u8];
    type Out = DemuxEvent;
    /// Malformed TS never errors (it resynchronises on `0x47` and skips what it
    /// cannot parse); the one error `feed`/`finish` can report is a sample
    /// whose timing cannot be represented (`Error::InvalidInput` on a PTS
    /// with no DTS), carried out instead of a fabricated value.
    type Error = crate::Error;

    fn feed(&mut self, input: &[u8], _now: Instant) -> core::result::Result<(), Self::Error> {
        StreamingTsDemux::feed(self, input)
    }

    fn poll(&mut self) -> Option<Self::Out> {
        self.poll_event()
    }

    fn finish(&mut self) -> core::result::Result<(), Self::Error> {
        StreamingTsDemux::finish(self)
    }

    /// Honest against the one fixed bound this demuxer enforces end-to-end:
    /// `MAX_UNATTRIBUTED_BYTES` (the never-claimed-PID replay buffer). That
    /// buffer self-corrects (evicts) *within* the same `feed` call that trips
    /// it, so `unattributed_bytes` is never observed sitting exactly at or over
    /// the cap once `feed` returns; only, in the flooding steady state, within
    /// one TS packet's payload of it. Reporting `saturated` only once that
    /// exact byte count is reached would therefore be true in name only
    /// (unreachable in practice); this instead predicts it one packet ahead:
    /// `saturated` once the worst case (another full-size payload) would push
    /// the buffer past the cap, which the eviction dynamics above make an
    /// always-reachable, real signal in sustained-flood conditions, not a
    /// fabricated one. The PES unit ceiling is the caller's
    /// ([`TsDemuxLimits::max_pes_unit_bytes`]) and is not reported here.
    fn demand(&self) -> Demand {
        if self
            .unattributed_bytes
            .saturating_add(PendingPacket::cost_of(TS_MAX_PAYLOAD_BYTES))
            > self.limits.max_unattributed_bytes
        {
            Demand::Saturated
        } else {
            Demand::Next {
                hint: TS_PACKET_SIZE,
            }
        }
    }
}
