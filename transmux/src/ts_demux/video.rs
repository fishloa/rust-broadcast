use super::*;

use crate::one_behind::one_behind_span;
/// One access unit entering a one-behind slot: the payload and sync flag of the
/// sample it becomes, the timing it was given, and the display events it raised.
pub(super) struct OneBehindAu {
    pub(super) data: bytes::Bytes,
    pub(super) is_sync: bool,
    pub(super) damaged: bool,
    pub(super) pts_uw: i128,
    pub(super) dts_uw: i128,
    pub(super) dts_source: DtsSource,
    pub(super) display: Option<Arc<DisplayInfo>>,
    pub(super) pending_events: PendingDisplayEvents,
}

/// Advance a one-behind (video/MPEG-H) pending slot with a newly-built sample,
/// emitting the *previous* pending sample now that its duration is known
/// (`duration_from_pts` selects the PTS delta for MPEG-H tracks, DTS delta for
/// video).
///
/// The display events an access unit raised travel **inside its slot**
/// ([`PendingOneBehind::pending_events`]) and are pushed immediately before
/// that slot's own `Sample`, with that sample's `dts`/`pts`/sync flag
/// (`docs/display-geometry/DESIGN.md` §6.5): a consumer sees the last
/// old-geometry sample, then `TrackUpdated` (if the codec config changed),
/// then `DisplayChanged`, then the first new-geometry sample - exactly the
/// order Phase 1a established for `TrackUpdated`.
pub(super) fn advance_one_behind(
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
        let (previous, next) = if duration_from_pts {
            (prev.pts_uw, pts_uw)
        } else {
            (prev.dts_uw, dts_uw)
        };
        let duration = one_behind_span(previous, next).unwrap_or_else(|| {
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
pub(super) fn flush_one_behind(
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
pub(super) fn annexb_to_length_prefixed_no_aud(annexb: &[u8]) -> Vec<u8> {
    broadcast_bitstream::annexb::length_prefix(
        annexb.len(),
        iter_annexb_nals(annexb).filter(|nal| {
            nal_unit_type(NalCodec::Avc, nal) != Some(broadcast_bitstream::nal::AVC_NAL_AUD)
        }),
    )
}

/// Build a video sample's coded bytes + sync flag from one Annex B (or raw
/// MPEG-2) access unit.
pub(super) fn video_sample_bytes(
    codec: VideoCodec,
    au_data: &bytes::Bytes,
) -> (bytes::Bytes, bool) {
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
