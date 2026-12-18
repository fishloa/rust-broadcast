use super::*;
/// Cut an AC-3 / E-AC-3 PES payload that lost TS packets into its whole
/// syncframes and keep only the ones whose own CRC verifies — AC-3 `crc2`
/// (ETSI TS 102 366 §4.4.5.2: "The 16-bit CRC applies to the entire
/// syncframe"), checked by [`broadcast_bitstream::ac3_syncframe::ac3_frame_crc_ok`],
/// or the single E-AC-3 CRC (§E.2.2: "covers the entire syncframe"; algorithm
/// §6.10.1).
///
/// A frame that fails the check is not delivered: its bytes are corrupt (or
/// a false syncword inside coded data) and a decoder cannot conceal a
/// corrupt audio frame the way it conceals a damaged video slice. The walk
/// goes through the demuxer's one frame walker
/// ([`broadcast_bitstream::frame::split_frames_with_tail`]) on the track's
/// own framing ([`Ac3Sync`] or [`Eac3Sync`]), resynchronising past a broken
/// frame so the frames after it are still found. Each frame dropped (a
/// failed CRC) and any skipped bytes are reported as one
/// [`ParseFinding::audio_frame_header`] at their offset in the payload, so
/// every loss is a [`Damage`] report.
///
/// Returns the verified syncframes in stream order (an E-AC-3 dependent
/// substream folded into the access unit before it by the walk).
pub(super) fn salvage_syncframes<'a>(
    kind: &AudioKind,
    payload: &'a [u8],
    findings: &mut broadcast_bitstream::Findings,
) -> Vec<&'a [u8]> {
    let mut frames = Vec::new();
    match kind {
        AudioKind::Ac3 => {
            for &(start, frame, _) in split_frames_with_tail::<Ac3Sync>(payload, findings).frames()
            {
                if ac3_frame_crc_ok(frame) {
                    frames.push(frame);
                } else {
                    findings.push(broadcast_bitstream::ParseFinding::audio_frame_header(start));
                }
            }
        }
        AudioKind::Eac3 => {
            for &(start, frame, _) in split_frames_with_tail::<Eac3Sync>(payload, findings).frames()
            {
                if eac3_frame_crc_ok(frame) {
                    frames.push(frame);
                } else {
                    findings.push(broadcast_bitstream::ParseFinding::audio_frame_header(start));
                }
            }
        }
        _ => {}
    }
    frames
}

/// Whether `codec` is an AC-3 / E-AC-3 audio track: the two families whose
/// syncframes each carry their own CRC (ETSI TS 102 366 §4.4.5.2 / §E.2.2),
/// so a damaged PES unit can be salvaged frame by frame.
pub(super) fn is_ac3_family(codec: Codec) -> bool {
    matches!(codec, Codec::Ac3 | Codec::Eac3)
}

/// The audio framing a salvageable codec's syncframes use.
pub(super) fn ac3_audio_kind(codec: Codec) -> AudioKind {
    match codec {
        Codec::Ac3 => AudioKind::Ac3,
        _ => AudioKind::Eac3,
    }
}

/// Salvage a damaged AC-3 / E-AC-3 PES unit frame by frame, under EITHER
/// [`UnitLossPolicy`] (owner decision 2026-12-18, #5053): every syncframe
/// whose own CRC verifies is kept, only the broken ones are dropped.
///
/// Each dropped frame (a failed CRC) is reported: one
/// [`DemuxEvent::Damage`] of [`DamageKind::MediaUnitDropped`] `"audio frame"`
/// at its offset in the unit, so a frame that fails the CRC is never dropped
/// silently — and is never delivered, under either policy (a decoder cannot
/// conceal a corrupt audio frame the way it conceals a damaged video slice).
///
/// Returns the rebuilt PES unit — the original header bytes followed by the
/// verified syncframes concatenated, a bounded `PES_packet_length`
/// (ISO/IEC 13818-1 §2.4.3.7) rewritten to the new payload length — or
/// `None` when no frame verified (the unit is lost whole). The caller feeds
/// the rebuilt unit through [`on_completed_pes`], which seeds the probe from
/// a verified frame, announces the track, and emits the frames with the
/// unit's own wire stamp, exactly as an intact unit's are.
pub(super) fn salvage_damaged_unit(
    stream: &StreamState,
    unit_start: Option<ByteRange>,
    pes_bytes: &[u8],
    events: &mut VecDeque<DemuxEvent>,
) -> Option<Vec<u8>> {
    if !is_ac3_family(stream.codec) {
        return None;
    }
    let Ok((pes, _)) = PesPacket::parse_unit(pes_bytes) else {
        return None;
    };
    if pes.payload.is_empty() {
        return None;
    }
    let kind = ac3_audio_kind(stream.codec);
    let mut findings = broadcast_bitstream::Findings::new();
    let frames = salvage_syncframes(&kind, pes.payload, &mut findings);
    let header_len = pes_bytes.len().saturating_sub(pes.payload.len());
    let base = unit_start.map_or(0, ByteRange::offset);
    for finding in findings.into_vec() {
        let offset = finding.offset().unwrap_or(0) as u64;
        let mut damage = Damage::from(finding).with_byte_range(ByteRange::new(
            base.saturating_add(u64::try_from(header_len).unwrap_or(u64::MAX))
                .saturating_add(offset),
            0,
        ));
        if let Some(track_id) = stream.live_track() {
            damage = damage.with_track(track_id);
        }
        events.push_back(DemuxEvent::damage(damage));
    }
    if frames.is_empty() {
        return None;
    }
    let payload_len: usize = frames.iter().map(|frame| frame.len()).sum();
    let mut unit = Vec::with_capacity(header_len + payload_len);
    unit.extend_from_slice(&pes_bytes[..header_len]);
    for frame in &frames {
        unit.extend_from_slice(frame);
    }
    // A bounded `PES_packet_length` (ISO/IEC 13818-1 §2.4.3.7, at offset 4)
    // states the bytes after its own field: rewrite it to the new payload
    // length so the rebuilt unit parses whole. The unbounded `0` stays 0.
    let declared = u16::from_be_bytes([
        unit[PES_LENGTH_FIELD_END - 2],
        unit[PES_LENGTH_FIELD_END - 1],
    ]);
    if declared != 0 {
        let body = unit.len() - PES_LENGTH_FIELD_END;
        let body = u16::try_from(body).unwrap_or(u16::MAX);
        unit[PES_LENGTH_FIELD_END - 2..PES_LENGTH_FIELD_END]
            .copy_from_slice(&body.to_be_bytes());
    }
    Some(unit)
}

/// Cut a damaged AC-3 / E-AC-3 PES unit down to its CRC-verified syncframes
/// and hand the rebuilt unit to [`on_completed_pes`], dropping the broken
/// frames (each reported, [`salvage_damaged_unit`]).
///
/// Returns `true` when the unit was handled here (the rebuilt unit, if any,
/// has been passed to [`on_completed_pes`]) — the caller must not run its
/// unit-level drop or flag rule. `false` means the caller's own rule
/// governs: a non-AC-3 codec, a unit whose PES header does not parse, or a
/// unit none of whose frames verified (a lost unit).
///
/// The rebuilt unit goes through the very same path an intact unit takes,
/// so a probing AC-3 / E-AC-3 PID is announced from its first verified
/// frame and its samples take the frame-exact cursor.
pub(super) fn deliver_salvaged_unit(
    stream: &mut StreamState,
    pid: Pid,
    unit_start: Option<ByteRange>,
    pes_bytes: &[u8],
    epoch: &mut ProgramEpoch,
    events: &mut VecDeque<DemuxEvent>,
) -> Result<bool> {
    let Some(unit) = salvage_damaged_unit(stream, unit_start, pes_bytes, events) else {
        return Ok(false);
    };
    // A damaged unit loses its bytes, so a frame tail held from the previous
    // unit can no longer be joined to what follows (issue #1160): the rebuilt
    // unit's verified frames are whole and stand on their own.
    clear_audio_carry(stream, events)?;
    on_completed_pes(
        stream,
        pid,
        unit_start,
        &bytes::Bytes::from(unit),
        epoch,
        events,
    )?;
    Ok(true)
}
