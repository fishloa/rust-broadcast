use super::super::*;
use super::*;

#[test]
fn a_stamp_exactly_half_the_clock_ahead_unwraps_forward() {
    let half = broadcast_common::clock33::WRAP_33BIT_HALF;
    assert_eq!(unwrap_ts(100, 100, 100 + half), i128::from(100 + half));
    assert_eq!(
        unwrap_ts(i128::from(100 + half), 100 + half, 100),
        i128::from(100 + 2 * half)
    );
}
/// Every section-carried `stream_type` (Table 2-34) classifies as
/// [`DataCarriage::Sections`]; the historical PES-carried 0x06/0x15 and
/// any unrecognised `stream_type` classify as [`DataCarriage::Pes`]
/// (issue #576).
#[test]
fn data_carriage_classifies_every_known_stream_type() {
    assert_eq!(data_carriage(0x06), DataCarriage::Pes, "PES private data");
    assert_eq!(data_carriage(0x15), DataCarriage::Pes, "metadata in PES");
    assert_eq!(data_carriage(0x7F), DataCarriage::Pes, "unrecognised → PES");

    for &st in &[
        STREAM_TYPE_PRIVATE_SECTIONS,
        STREAM_TYPE_DSMCC_TYPE_A,
        STREAM_TYPE_DSMCC_TYPE_B,
        STREAM_TYPE_DSMCC_TYPE_C,
        STREAM_TYPE_DSMCC_TYPE_D,
        STREAM_TYPE_DSMCC_SYNC_DOWNLOAD,
        STREAM_TYPE_SCTE35,
    ] {
        assert_eq!(
            data_carriage(st),
            DataCarriage::Sections,
            "stream_type {st:#04X} must be section-carried"
        );
    }
}
/// Any `stream_type` not mapped to a decoded codec becomes opaque
/// [`Codec::Data`] (never `None`/dropped — issue #576).
#[test]
fn from_stream_type_unknown_becomes_opaque_data() {
    assert_eq!(Codec::from_stream_type(STREAM_TYPE_AVC), Codec::H264);
    assert_eq!(Codec::from_stream_type(0x7F), Codec::Data(0x7F));
    assert_eq!(
        Codec::from_stream_type(STREAM_TYPE_SCTE35),
        Codec::Data(STREAM_TYPE_SCTE35)
    );
}
/// A PID whose payload floods in but which never appears in any PAT/PMT
/// (the full-multiplex unrelated-service case) must not grow the
/// `unattributed` buffer without bound: it is FIFO-capped at
/// `MAX_UNATTRIBUTED_BYTES` regardless of how much arrives.
#[test]
fn unattributed_buffer_is_bounded_for_never_claimed_pid() {
    // Enough packets that the raw payload total is several times the cap,
    // so eviction must have run.
    let target_bytes = MAX_UNATTRIBUTED_BYTES * 3;
    let packet_count = target_bytes / PACKET_PAYLOAD_LEN + 1;
    let unclaimed_pid: Pid = Pid::from_const(0x0123); // never introduced via PAT/PMT

    let mut demux = StreamingTsDemux::new(test_limits());
    for i in 0..packet_count {
        demux
            .feed(&payload_only_packet(unclaimed_pid, i as u8))
            .expect("valid timing");
    }

    // The counter is capped …
    assert!(
        demux.unattributed_bytes <= MAX_UNATTRIBUTED_BYTES,
        "unattributed_bytes {} exceeded cap {}",
        demux.unattributed_bytes,
        MAX_UNATTRIBUTED_BYTES
    );
    // … eviction genuinely fired (we fed far more than the cap) …
    assert!(
        demux.unattributed_bytes > 0,
        "expected the never-claimed PID's payload to be buffered"
    );
    // … and the counter matches the bytes actually retained in the map
    // (accounting stays consistent through eviction).
    let actual: usize = demux
        .unattributed
        .values()
        .flat_map(|q| q.iter())
        .map(PendingPacket::cost)
        .sum();
    assert_eq!(
        actual, demux.unattributed_bytes,
        "unattributed_bytes drifted from the real retained size"
    );
}
/// A PID whose PES never completes (`payload_unit_start` never recurs —
/// a wedged encoder, a lossy capture, or a hostile stream) must not grow
/// its `Carrier::Pes` buffer when the caller supplies a bound:
/// `max_pes_unit_bytes` must trip, dropping the partial PES and raising a
/// [`DemuxEvent::Discontinuity`], and the PID must keep working normally
/// afterward (resync proof) rather than being wedged or OOMing.
#[test]
fn runaway_pes_without_payload_unit_start_is_bounded_when_the_caller_sets_a_cap() {
    use crate::collect::{Collected as Media, CollectedTrack as Track};
    use crate::pipeline::{CodecConfig, Sample, TrackSpec};
    use crate::rtp_sdp::avc_config_from_sprop;

    // A tiny real single-video-track TS (PAT + PMT + a few PES access
    // units), muxed by this crate's own `TsMuxStage` — registers one H.264 ES
    // (`Carrier::Pes`) at the single-track convention PID (`ES_PID_BASE`
    // in `ts_mux.rs`, `0x0100`).
    const ES_PID: Pid = Pid::from_const(0x0100);
    let avc = avc_config_from_sprop("Z0IAKeKQFAe2AtwEBAaQeJEV,aM48gA==").unwrap();
    let spec = TrackSpec::new(
        TrackId::new(1),
        VIDEO_TIMESCALE,
        CodecConfig::Avc {
            config: avc,
            width: 0,
            height: 0,
        },
    );
    let frame_dur = VIDEO_TIMESCALE.get() / 30;
    let samples: Vec<Sample> = (0..3u32)
        .map(|i| {
            let nal = [0x65u8, 0xAA, i as u8];
            let mut data = (nal.len() as u32).to_be_bytes().to_vec();
            data.extend_from_slice(&nal);
            let dts = i64::from(i) * i64::from(frame_dur);
            Sample::new(data, Some(dts), Some(dts), Some(frame_dur), i == 0)
        })
        .collect::<Result<Vec<_>>>()
        .expect("valid timing");
    let track = Track::new(spec, samples);
    let media = Media::new(vec![track], VIDEO_TIMESCALE);
    let ts_bytes = crate::ts_mux::mux_media_with(&media, Some(crate::DEFAULT_PSI_INTERVAL))
        .expect("mux to TS");

    let mut demux = StreamingTsDemux::new(TsDemuxLimits {
        max_pes_unit_bytes: TEST_PES_CAP_NZ,
        ..test_limits()
    });
    demux.feed(&ts_bytes).expect("valid timing");
    // Drain the legitimate startup events (TrackAdded/Sample/…) — not
    // under test here, just clearing the queue for a clean assertion
    // below.
    while demux.poll_event().is_some() {}
    assert!(
        demux.streams.contains_key(&ES_PID),
        "expected the muxed video ES at PID {ES_PID:#06X} — TsMuxStage's ES_PID_BASE convention"
    );

    // Now flood that PID with continuation-only packets (pusi = 0): the
    // PES never completes, exactly the audit-ingest scenario.
    // Each continuation packet contributes `PACKET_PAYLOAD_LEN` (184)
    // bytes; comfortably more than `TEST_PES_CAP / 184` packets
    // are fed so the cap must trip well before the loop ends.
    // Start an in-progress PES on this PID so the continuation flood
    // below actually accumulates (a bare continuation before any PUSI is
    // ignored, mirroring PesAssembler).
    let mut cc: u8 = 0;
    let mut pkt = [0xFFu8; TS_PACKET_SIZE];
    pkt[0] = 0x47;
    pkt[1] = 0x40 | (((ES_PID.value() >> 8) as u8) & PID_HI_MASK);
    pkt[2] = (ES_PID.value() & 0xFF) as u8;
    pkt[3] = 0x10 | (cc & 0x0F);
    cc = cc.wrapping_add(1);
    demux.feed(&pkt).expect("valid timing");
    let mut hit_cap = false;
    for _ in 0..30_000u32 {
        let mut pkt = [0xFFu8; TS_PACKET_SIZE];
        pkt[0] = 0x47;
        pkt[1] = ((ES_PID.value() >> 8) as u8) & PID_HI_MASK; // pusi = 0
        pkt[2] = (ES_PID.value() & 0xFF) as u8;
        pkt[3] = 0x10 | (cc & 0x0F);
        cc = cc.wrapping_add(1);
        demux.feed(&pkt).expect("valid timing");
        if matches!(
            demux.poll_event(),
            Some(DemuxEvent::Discontinuity {
                provenance,
                kind: DiscontinuityKind::BudgetExceeded { .. },
                ..
            }) if provenance.pid == Some(ES_PID)
        ) {
            hit_cap = true;
            break;
        }
    }
    assert!(
        hit_cap,
        "expected the caller's TEST_PES_CAP to trip well within 30000 continuation \
         packets (never grow past the supplied bound)"
    );
    let cap_len = match &demux.streams.get(&ES_PID).unwrap().carrier {
        Carrier::Pes(a) => a.len(),
        Carrier::Section(_) => 0,
    };
    assert_eq!(cap_len, 0, "carrier must reset to 0 once the cap trips");

    // Resync proof: a fresh payload_unit_start after the overflow is
    // accepted normally (the assembler was reset, not wedged).
    const PUSI_BIT: u8 = 0x40; // payload_unit_start_indicator (ISO/IEC 13818-1 §2.4.3.2)
    let mut pkt = [0xFFu8; TS_PACKET_SIZE];
    pkt[0] = 0x47;
    pkt[1] = PUSI_BIT | (((ES_PID.value() >> 8) as u8) & PID_HI_MASK);
    pkt[2] = (ES_PID.value() & 0xFF) as u8;
    pkt[3] = 0x10 | (cc & 0x0F);
    pkt[4] = 0; // pointer/no-op first byte for a PES (not a pointer_field — PES has none)
    demux.feed(&pkt).expect("valid timing");
    assert_eq!(
        {
            let s = demux.streams.get(&ES_PID).unwrap();
            match &s.carrier {
                Carrier::Pes(a) => a.len(),
                Carrier::Section(_) => 0,
            }
        },
        PACKET_PAYLOAD_LEN,
        "a fresh payload_unit_start must be accepted and start a new count"
    );
}
/// A legitimate high-bitrate access unit larger than the former 4 MiB
/// library cap comes back whole with the default (unlimited)
/// configuration (#4146).
#[test]
fn an_access_unit_larger_than_four_mebibytes_is_whole_by_default() {
    use crate::collect::{Collected as Media, CollectedTrack as Track};
    use crate::pipeline::{CodecConfig, Sample, TrackSpec};
    use crate::rtp_sdp::avc_config_from_sprop;

    const BIG_NAL_BYTES: usize = TEST_PES_CAP + 1024;
    /// A leading AVC access unit delimiter, so neither the muxer nor the
    /// demux inserts or drops one and the bytes round-trip exactly.
    const AUD: [u8; 6] = [0, 0, 0, 2, 0x09, 0xF0];
    let avc = avc_config_from_sprop("Z0IAKeKQFAe2AtwEBAaQeJEV,aM48gA==").unwrap();
    let spec = TrackSpec::new(
        TrackId::new(1),
        VIDEO_TIMESCALE,
        CodecConfig::Avc {
            config: avc,
            width: 0,
            height: 0,
        },
    );
    let frame_dur = VIDEO_TIMESCALE.get() / 30;
    let mut small = AUD.to_vec();
    small.extend_from_slice(&[0, 0, 0, 3, 0x65, 0xAA, 0x00]);
    let mut big = AUD.to_vec();
    big.extend_from_slice(&(BIG_NAL_BYTES as u32).to_be_bytes());
    big.push(0x41);
    big.extend_from_slice(&alloc::vec![0xA5u8; BIG_NAL_BYTES - 1]);
    let samples = alloc::vec![
        Sample::new(small, Some(0), Some(0), Some(frame_dur), true).expect("valid timing"),
        Sample::new(
            big.clone(),
            Some(i64::from(frame_dur)),
            Some(i64::from(frame_dur)),
            Some(frame_dur),
            false,
        )
        .expect("valid timing"),
    ];
    let media = Media::new(alloc::vec![Track::new(spec, samples)], VIDEO_TIMESCALE);
    let ts = crate::ts_mux::mux_media_with(&media, Some(crate::DEFAULT_PSI_INTERVAL))
        .expect("mux to TS");

    let mut demux = StreamingTsDemux::new(test_limits());
    assert_eq!(
        demux.max_pes_unit_bytes(),
        NonZeroUsize::MAX,
        "the test configuration sets no reachable ceiling"
    );
    demux.feed(&ts).expect("valid timing");
    demux.finish().expect("valid timing");
    let mut big_sample = None;
    while let Some(event) = demux.poll_event() {
        match event {
            DemuxEvent::Sample { sample, .. } if sample.data.len() > TEST_PES_CAP => {
                big_sample = Some(sample);
            }
            DemuxEvent::Discontinuity {
                kind: DiscontinuityKind::BudgetExceeded { .. },
                ..
            } => panic!("the default configuration must not drop the access unit"),
            _ => {}
        }
    }
    let got = big_sample.expect("the >4 MiB access unit is delivered");
    assert_eq!(got.data, big, "the access unit comes back whole");
}
/// A caller-supplied PES unit limit reports the existing typed overflow
/// event for a unit above it (#4146).
#[test]
fn a_caller_pes_limit_reports_the_typed_overflow_event() {
    use crate::collect::{Collected as Media, CollectedTrack as Track};
    use crate::pipeline::{CodecConfig, Sample, TrackSpec};
    use crate::rtp_sdp::avc_config_from_sprop;

    const CAP: usize = 1024;
    const UNIT_BYTES: usize = 2048;
    let avc = avc_config_from_sprop("Z0IAKeKQFAe2AtwEBAaQeJEV,aM48gA==").unwrap();
    let spec = TrackSpec::new(
        TrackId::new(1),
        VIDEO_TIMESCALE,
        CodecConfig::Avc {
            config: avc,
            width: 0,
            height: 0,
        },
    );
    let mut data = alloc::vec![0, 0, 0, 2, 0x09, 0xF0];
    data.extend_from_slice(&(UNIT_BYTES as u32).to_be_bytes());
    data.push(0x41);
    data.extend_from_slice(&alloc::vec![0xA5u8; UNIT_BYTES - 1]);
    let sample = Sample::new(data, Some(0), Some(0), Some(3_000), false).expect("valid timing");
    let media = Media::new(
        alloc::vec![Track::new(spec, alloc::vec![sample])],
        VIDEO_TIMESCALE,
    );
    let ts = crate::ts_mux::mux_media_with(&media, Some(crate::DEFAULT_PSI_INTERVAL))
        .expect("mux to TS");

    let cap = NonZeroUsize::new(CAP).expect("a non-zero cap");
    let mut demux = StreamingTsDemux::new(TsDemuxLimits {
        max_pes_unit_bytes: cap,
        ..test_limits()
    });
    demux.feed(&ts).expect("valid timing");
    demux.finish().expect("valid timing");
    let mut overflow = None;
    while let Some(event) = demux.poll_event() {
        if let DemuxEvent::Discontinuity {
            kind: DiscontinuityKind::BudgetExceeded { bytes },
            ..
        } = event
        {
            overflow = Some(bytes);
        }
    }
    let dropped = overflow.expect("the unit above the caller's cap raises the typed event");
    assert!(
        dropped > CAP as u64,
        "the event reports the dropped unit's size ({dropped} > {CAP})"
    );
}
/// The B8 attack (media plane step 2 fix wave 3): a PMT declares two
/// PIDs — PID A (rank 0, H.264) whose parameter sets never arrive (a
/// broken encoder, not malice: every sample here is deliberately
/// non-sync so `TsMuxStage` never injects SPS/PPS in-band), and PID B (rank
/// 1, opaque data) whose config resolves on its very first access unit.
/// PID A's `ConfigProbe` never resolves, so it stays `Probing` forever;
/// before this fix its `backlog` grew without bound, and — because
/// `try_promote_ready` `break`s at the first still-`Probing` PID — PID
/// B's `Parked` backlog grew as collateral for exactly as long. Both
/// PIDs' own `backlog_bytes` must stay capped at
/// `MAX_PROBE_BACKLOG_BYTES` regardless of which path (its own overflow,
/// or being unblocked once the other is abandoned) it actually takes.
/// #4338: the per-PID backlog bound alone let a PMT that names many PIDs
/// multiply it. A head H.264 PID that never resolves holds thirty parked
/// data PIDs behind it; their backlogs together stay within the caller's
/// `max_probe_backlog_total_bytes`, the PIDs past it are abandoned and
/// reported.
#[test]
fn probe_backlogs_together_stay_within_the_caller_total() {
    use crate::collect::{Collected as Media, CollectedTrack as Track};
    use crate::pipeline::{CodecConfig, DataCarriage, Sample, TrackSpec};
    use crate::rtp_sdp::avc_config_from_sprop;

    const DATA_TRACKS: u32 = 30;
    const SAMPLE_COUNT: u32 = 400;
    const SAMPLE_BYTES: usize = 1024;
    const TOTAL: usize = 2 << 20;
    let frame_dur = VIDEO_TIMESCALE.get() / 30;
    let avc = avc_config_from_sprop("Z0IAKeKQFAe2AtwEBAaQeJEV,aM48gA==").unwrap();
    let video_spec = TrackSpec::new(
        TrackId::new(1),
        VIDEO_TIMESCALE,
        CodecConfig::Avc {
            config: avc,
            width: 0,
            height: 0,
        },
    );
    let samples = |byte: u8, sync: bool, nal: bool| -> Vec<Sample> {
        (0..SAMPLE_COUNT)
            .map(|i| {
                let mut body = alloc::vec![byte; SAMPLE_BYTES];
                if nal {
                    body[0] = 0x41;
                    let mut data = (body.len() as u32).to_be_bytes().to_vec();
                    data.extend_from_slice(&body);
                    body = data;
                }
                let dts = i64::from(i) * i64::from(frame_dur);
                Sample::new(body, Some(dts), Some(dts), Some(frame_dur), sync)
            })
            .collect::<Result<Vec<_>>>()
            .expect("valid timing")
    };
    let mut tracks = alloc::vec![Track::new(video_spec, samples(0xAA, false, true))];
    for n in 0..DATA_TRACKS {
        let spec = TrackSpec::new(
            TrackId::new(2 + n),
            VIDEO_TIMESCALE,
            CodecConfig::Data {
                identity: DataIdentity::Ts {
                    stream_type: 0x7F,
                    descriptors: Vec::new(),
                    carriage: DataCarriage::Pes,
                },
            },
        );
        tracks.push(Track::new(spec, samples(0xBB, true, false)));
    }
    let media = Media::new(tracks, VIDEO_TIMESCALE);
    let ts_bytes = crate::ts_mux::mux_media_with(&media, Some(crate::DEFAULT_PSI_INTERVAL))
        .expect("mux to TS");
    drop(media);

    let mut demux = StreamingTsDemux::new(TsDemuxLimits {
        max_probe_backlog_total_bytes: TOTAL,
        ..test_limits()
    });
    let mut peak = 0usize;
    let mut abandoned = 0usize;
    for chunk in ts_bytes.chunks(TS_PACKET_SIZE * 64) {
        demux.feed(chunk).expect("feed");
        let held = demux.streams.values().fold(0usize, |sum, stream| {
            sum.saturating_add(stream.backlog_bytes)
        });
        peak = peak.max(held);
        while let Some(event) = demux.poll_event() {
            if let DemuxEvent::TrackAbandoned {
                reason: AbandonReason::BudgetExceeded,
                ..
            } = event
            {
                abandoned += 1;
            }
        }
    }
    assert!(
        peak <= TOTAL + SAMPLE_BYTES * 2,
        "{peak} bytes held across PIDs"
    );
    assert!(abandoned > 0, "the PIDs past the total are reported");
}
#[test]
fn probe_backlog_is_bounded_for_both_the_never_resolving_pid_and_its_collateral_pid() {
    use crate::collect::{Collected as Media, CollectedTrack as Track};
    use crate::pipeline::{CodecConfig, DataCarriage, Sample, TrackSpec};
    use crate::rtp_sdp::avc_config_from_sprop;

    // Comfortably more than MAX_PROBE_BACKLOG_BYTES per track (~4.9 MiB).
    const SAMPLE_BYTES: usize = 4096;
    const SAMPLE_COUNT: u32 = 1200;
    let frame_dur = VIDEO_TIMESCALE.get() / 30;

    // PID A (rank 0, ES_PID_BASE = 0x0100 in `ts_mux.rs`): H.264, never
    // carries SPS/PPS — every sample is deliberately non-sync, so
    // `build_annexb_au` never injects the parameter sets it otherwise
    // would on a keyframe. This probe can never resolve.
    let avc = avc_config_from_sprop("Z0IAKeKQFAe2AtwEBAaQeJEV,aM48gA==").unwrap();
    let video_spec = TrackSpec::new(
        TrackId::new(1),
        VIDEO_TIMESCALE,
        CodecConfig::Avc {
            config: avc,
            width: 0,
            height: 0,
        },
    );
    let video_samples: Vec<Sample> = (0..SAMPLE_COUNT)
        .map(|i| {
            let mut nal = alloc::vec![0x41u8]; // nal_unit_type = 1 (non-IDR slice)
            nal.resize(SAMPLE_BYTES, 0xAA);
            let mut data = (nal.len() as u32).to_be_bytes().to_vec();
            data.extend_from_slice(&nal);
            let dts = i64::from(i) * i64::from(frame_dur);
            Sample::new(data, Some(dts), Some(dts), Some(frame_dur), false)
        })
        .collect::<Result<Vec<_>>>()
        .expect("valid timing");
    let video_track = Track::new(video_spec, video_samples);

    // PID B (rank 1): opaque data — `ConfigProbe::Data` resolves on its
    // very first access unit (already fully known from the PMT alone),
    // so it goes straight to `Parked` and stays there for as long as PID
    // A blocks it.
    let data_spec = TrackSpec::new(
        TrackId::new(2),
        VIDEO_TIMESCALE,
        CodecConfig::Data {
            identity: DataIdentity::Ts {
                stream_type: 0x7F,
                descriptors: Vec::new(),
                carriage: DataCarriage::Pes,
            },
        },
    );
    let data_samples: Vec<Sample> = (0..SAMPLE_COUNT)
        .map(|i| {
            let payload = alloc::vec![0xBBu8; SAMPLE_BYTES];
            let dts = i64::from(i) * i64::from(frame_dur);
            Sample::new(payload, Some(dts), Some(dts), Some(frame_dur), true)
        })
        .collect::<Result<Vec<_>>>()
        .expect("valid timing");
    let data_track = Track::new(data_spec, data_samples);

    let media = Media::new(vec![video_track, data_track], VIDEO_TIMESCALE);
    let ts_bytes = crate::ts_mux::mux_media_with(&media, Some(crate::DEFAULT_PSI_INTERVAL))
        .expect("mux to TS");

    let mut demux = StreamingTsDemux::new(test_limits());
    demux.feed(&ts_bytes).expect("valid timing");
    let mut abandoned_pids: Vec<Pid> = Vec::new();
    while let Some(ev) = demux.poll_event() {
        if let DemuxEvent::TrackAbandoned {
            reason: AbandonReason::BudgetExceeded,
            provenance,
            ..
        } = ev
            && let Some(pid) = provenance.pid
        {
            abandoned_pids.push(pid);
        }
    }
    assert!(
        !abandoned_pids.is_empty(),
        "expected at least one TrackAbandoned{{BudgetExceeded}} from an abandoned probe backlog \
         (issue #774: this replaced the mis-typed Discontinuity this path used to emit)"
    );

    // issue #774: this path used to emit a mis-typed `Discontinuity` for
    // exactly this condition — re-feed and confirm none appears anymore.
    let mut demux2 = StreamingTsDemux::new(test_limits());
    demux2.feed(&ts_bytes).expect("valid timing");
    let saw_discontinuity_for_abandoned_pid = std::iter::from_fn(|| demux2.poll_event())
        .any(|ev| matches!(ev, DemuxEvent::Discontinuity { provenance, .. } if provenance.pid == Some(PID_A)));
    assert!(
        !saw_discontinuity_for_abandoned_pid,
        "a probe-backlog-budget abandonment (issue #774) must be a TrackAbandoned, \
         never a Discontinuity"
    );

    // The invariant this fix establishes: neither PID's own tracked
    // backlog byte total ever exceeded the cap.
    for (&pid, stream) in demux.streams.iter() {
        assert!(
            stream.backlog_bytes <= MAX_PROBE_BACKLOG_BYTES,
            "PID {pid:#06X} backlog_bytes {} exceeded cap {MAX_PROBE_BACKLOG_BYTES}",
            stream.backlog_bytes
        );
    }

    // PID A specifically must never have resolved — its parameter sets
    // never arrived, so it must be Abandoned, not Live.
    const PID_A: Pid = Pid::from_const(0x0100);
    let abandoned = matches!(
        demux.streams.get(&PID_A).and_then(|s| s.track.as_ref()),
        Some(TrackState::Abandoned)
    );
    assert!(abandoned, "PID A must be Abandoned, never Live");

    // PID B (rank 1, ES_PID_BASE + 1) must have made progress — either
    // promoted to Live once PID A was abandoned, or itself abandoned —
    // never left permanently wedged in Probing/Parked with an
    // ever-growing backlog.
    const PID_B: Pid = Pid::from_const(0x0101);
    let pid_b_resolved = matches!(
        demux.streams.get(&PID_B).and_then(|s| s.track.as_ref()),
        Some(TrackState::Live(_)) | Some(TrackState::Abandoned)
    );
    assert!(
        pid_b_resolved,
        "PID B must reach a final disposition (Live or Abandoned), not stay wedged"
    );
}
/// `TrackAbandoned { reason: AbandonReason::ConfigUnrecoverable, .. }`
/// (issue #774): a PMT-listed H.264 PID whose SPS/PPS never arrive stays
/// `Probing` for the life of the input — well under
/// `MAX_PROBE_BACKLOG_BYTES` here (the B8 byte-cap path is a *different*
/// abandonment reason, covered above), so it only reaches a final
/// disposition once `finish()` concludes end-of-input that the config
/// will never resolve. No `track_id` was ever assigned (`TrackAdded`
/// never fired), so `track_id` must be `None`.
#[test]
fn track_abandoned_config_unrecoverable_fires_at_finish() {
    use crate::collect::{Collected as Media, CollectedTrack as Track};
    use crate::pipeline::{CodecConfig, Sample, TrackSpec};
    use crate::rtp_sdp::avc_config_from_sprop;

    const PID_A: Pid = Pid::from_const(0x0100);
    let frame_dur = VIDEO_TIMESCALE.get() / 30;
    let avc = avc_config_from_sprop("Z0IAKeKQFAe2AtwEBAaQeJEV,aM48gA==").unwrap();
    let video_spec = TrackSpec::new(
        TrackId::new(1),
        VIDEO_TIMESCALE,
        CodecConfig::Avc {
            config: avc,
            width: 0,
            height: 0,
        },
    );
    // A handful of small, deliberately non-sync access units — never
    // enough to trip MAX_PROBE_BACKLOG_BYTES, so the only way this PID
    // ever reaches a final disposition is `finish()`'s end-of-input
    // conclusion.
    let video_samples: Vec<Sample> = (0..5u32)
        .map(|i| {
            let nal = alloc::vec![0x41u8, 0xAA, 0xBB]; // non-IDR slice, no SPS/PPS
            let mut data = (nal.len() as u32).to_be_bytes().to_vec();
            data.extend_from_slice(&nal);
            let dts = i64::from(i) * i64::from(frame_dur);
            Sample::new(data, Some(dts), Some(dts), Some(frame_dur), false)
        })
        .collect::<Result<Vec<_>>>()
        .expect("valid timing");
    let video_track = Track::new(video_spec, video_samples);
    let media = Media::new(vec![video_track], VIDEO_TIMESCALE);
    let ts_bytes = crate::ts_mux::mux_media_with(&media, Some(crate::DEFAULT_PSI_INTERVAL))
        .expect("mux to TS");

    let mut demux = StreamingTsDemux::new(test_limits());
    demux.feed(&ts_bytes).expect("valid timing");
    assert!(
        !matches!(
            demux.streams.get(&PID_A).and_then(|s| s.track.as_ref()),
            Some(TrackState::Abandoned)
        ),
        "sanity: PID A must still be Probing before finish() — the byte cap must not \
         have tripped (this test is about the end-of-input path, not the budget one)"
    );
    while demux.poll_event().is_some() {}

    demux.finish().expect("valid timing");
    let mut saw_config_unrecoverable = false;
    while let Some(ev) = demux.poll_event() {
        if let DemuxEvent::TrackAbandoned {
            track_id,
            reason: AbandonReason::ConfigUnrecoverable,
            provenance,
        } = ev
        {
            assert_eq!(
                track_id, None,
                "a track abandoned before ever resolving has no track_id to report"
            );
            assert_eq!(provenance.pid, Some(PID_A));
            saw_config_unrecoverable = true;
        }
    }
    assert!(
        saw_config_unrecoverable,
        "expected TrackAbandoned{{ConfigUnrecoverable}} once finish() concludes PID A's \
         config will never resolve"
    );
}
/// The probe chooses its frame by `crc2` (ETSI TS 102 366 §E.2.2): a
/// header-shaped frame a lost packet damaged, in front of an intact one,
/// must not describe the stream. The damaged frame says `bsmod` 5, the
/// intact one 0; the first PES holds both, then a second PES completes the
/// first. Unfixed (the first header-valid frame was used) this is 5.
#[test]
fn eac3_probe_skips_a_damaged_frame_in_front_of_an_intact_one() {
    use test_harness::ac3::{damaged_for_tests, eac3_bsi};
    let bad = damaged_for_tests(eac3_bsi(0, 0, 63, 2, false, 0, 3, None, Some(5)));
    let good = eac3_bsi(0, 0, 63, 2, false, 0, 3, None, Some(0));
    let pes = [bad, good.clone(), good].concat();
    assert_eq!(live_eac3_bsmod(&eac3_pes_ts(&[pes.clone(), pes])), Some(0));
}
/// `bsmod` is the stream's, not the chosen frame's: the first intact frame
/// carries no `infomdate` (so `0` in isolation, §F.6.2.8) and a later one
/// in the same window carries `bsmod` 2 (the TNT audio-description track
/// alternates exactly so). Unfixed (the isolated first frame's `bsmod`) this
/// is 0, the value `m6-single`'s second track wrongly had before #1315.
#[test]
fn eac3_bsmod_comes_from_the_first_intact_frame_that_carries_it() {
    use test_harness::ac3::eac3_bsi;
    let none = eac3_bsi(0, 0, 63, 2, false, 0, 3, None, None);
    let two = eac3_bsi(0, 0, 63, 2, false, 0, 3, None, Some(2));
    let pes = [none.clone(), two, none].concat();
    assert_eq!(live_eac3_bsmod(&eac3_pes_ts(&[pes.clone(), pes])), Some(2));
}
/// A track whose every frame fails its CRC is not announced (#5053): a
/// corrupt syncframe is never delivered, so a config read from one would
/// describe a track with nothing to play. The track resolves once a frame
/// verifies.
#[test]
fn eac3_probe_with_no_intact_frame_does_not_announce_the_track() {
    use test_harness::ac3::{damaged_for_tests, eac3_bsi};
    let bad = damaged_for_tests(eac3_bsi(0, 0, 63, 2, false, 0, 3, None, Some(2)));
    let pes = [bad.clone(), bad].concat();
    assert_eq!(live_eac3_bsmod(&eac3_pes_ts(&[pes.clone(), pes])), None);
}
/// An E-AC-3 PID whose first access unit can never be proven complete (an
/// independent frame followed only by dependent frames, every one chained,
/// so neither a repeated independent frame nor a broken chain ever ends the
/// access unit) resolves from the frames held once it has
/// `EAC3_PROBE_MAX_FRAMES` of them, with no `finish()`. One frame fewer and
/// it must still be waiting.
#[test]
fn eac3_probe_that_never_completes_resolves_after_the_bound() {
    use broadcast_bitstream::ac3_syncframe::Ec3SyncframeInfo;
    use test_harness::ac3::seven_one_eac3_es;

    let au = seven_one_eac3_es();
    let frames = Ec3SyncframeInfo::from_es_all(&au);
    assert_eq!(frames.len(), 2, "independent + dependent");
    let dep_at = (frames[0].frmsiz() as usize + 1) * 2;
    let dep_only = au[dep_at..].to_vec();
    let build = |pes_count: usize| {
        let mut v = alloc::vec![au.clone()];
        v.extend((1..pes_count).map(|_| dep_only.clone()));
        eac3_pes_ts(&v)
    };
    // A bounded PES is delivered as soon as its stated length is complete
    // (ISO/IEC 13818-1 §2.4.3.7; `PesAssembler` closes it there, not at the
    // next PUSI), so `n` PES reach the probe as `n` access units; the first
    // holds two frames and every later one a dependent, so `n` of them are
    // `n + 1` chained frames.
    let bound = EAC3_PROBE_MAX_FRAMES;
    assert_eq!(live_eac3_tracks(&build(bound - 2)), 0, "one frame short");
    assert_eq!(live_eac3_tracks(&build(bound - 1)), 1, "bound reached");
}
/// A lossy capture: every PES is an access unit followed by bytes that are
/// not a syncword, so a chain-verified access unit never appears. The probe
/// settles for the broken-chain access unit on the first payload instead of
/// stalling; but an access unit that merely ends (more of it may follow,
/// #1186) is still waited on.
#[test]
fn eac3_probe_on_lossy_capture_settles_for_a_broken_chain() {
    use test_harness::ac3::seven_one_eac3_es;

    let clean = seven_one_eac3_es();
    let mut lossy = clean.clone();
    lossy.extend_from_slice(&[0x43, 0x8B, 0x88, 0xBC, 0xA9, 0xB4, 0x00, 0x15]);
    // A bounded PES is delivered as soon as its stated length is complete
    // (not with the next PES, as before `PesAssembler` closed at its stated
    // length), so one PES is one access unit at the probe. A single PES is
    // under the resynchroniser's lock confirmations, so pad the stream.
    assert_eq!(
        live_eac3_tracks(&padded(eac3_pes_ts(&[lossy]))),
        1,
        "broken chain"
    );
    assert_eq!(
        live_eac3_tracks(&padded(eac3_pes_ts(&[clean]))),
        0,
        "the access unit merely ends"
    );
}
/// Head-of-line blocking: a PMT-first (non-video) PID whose probe never
/// resolves must not hold back the PIDs after it forever. Two later PIDs
/// (one stalled head, two unstalled followers) must both be promoted, in
/// PMT order, once the head has been `Probing` for `PROBE_HEAD_BLOCK_AUS`
/// access units — with no `finish()`.
#[test]
fn stalled_probe_does_not_block_later_pids_forever() {
    let ts = stalled_head_ts(PROBE_HEAD_BLOCK_AUS + 20, 2, 4, true, false);
    let pids = live_track_added_pids(&ts);
    assert_eq!(
        pids,
        vec![0x0101, 0x0102],
        "both data PIDs promoted, in PMT order, past the stalled head"
    );
}
/// The other half of the bound: below `PROBE_HEAD_BLOCK_AUS` the head
/// still blocks, so PMT declaration order (track ids) is preserved for a
/// probe that is merely slow.
#[test]
fn slow_probe_still_blocks_later_pids_below_the_bound() {
    let ts = stalled_head_ts(PROBE_HEAD_BLOCK_AUS - 20, 2, 4, true, false);
    assert!(
        live_track_added_pids(&ts).is_empty(),
        "a probe below the bound keeps PMT-order promotion"
    );
}
/// Round-2 audit: a *video* head that is slow to resolve (a long GOP: more
/// than `PROBE_HEAD_BLOCK_AUS` access units before the first parameter
/// sets) must NOT be stepped over. Otherwise the two later PIDs would be
/// promoted first as tracks 1 and 2 and the video would surface as track
/// 3, breaking consumers (`ts_hls`, `multimux`) that treat the PMT-first
/// video as track 1. Video must be track 1 and the others 2 and 3, in PMT
/// order, and nothing is announced before the video resolves.
#[test]
fn slow_video_head_keeps_track_id_one() {
    // Still unresolved after the bound: nothing may be promoted.
    let unresolved = stalled_head_ts(PROBE_HEAD_BLOCK_AUS + 20, 2, 4, false, false);
    assert!(
        live_track_added_ids(&unresolved).is_empty(),
        "a video head past the bound must still block later PIDs"
    );
    // Resolves late (after the bound): ids follow PMT order.
    let resolved = stalled_head_ts(PROBE_HEAD_BLOCK_AUS + 20, 2, 4, false, true);
    assert_eq!(
        live_track_added_ids(&resolved),
        vec![(0x0100, 1), (0x0101, 2), (0x0102, 3)],
        "slow video must be track 1, later PIDs 2 and 3"
    );
}
/// Round-3 audit A: a stalled non-video head that the 512-AU bound steps
/// over counts toward `TracksResolved`, so a consumer that waits for it
/// (multimux `ProgramTracker`) announces the programme. The signal comes
/// after both promoted tracks' `TrackAdded`, exactly once.
#[test]
fn stalled_head_counts_toward_tracks_resolved() {
    let ts = stalled_head_ts(PROBE_HEAD_BLOCK_AUS + 20, 2, 4, true, false);
    let seen = seen_events(&ts);
    assert_eq!(added(&seen), vec![(0x0101, 1), (0x0102, 2)]);
    let resolved: Vec<usize> = seen
        .iter()
        .enumerate()
        .filter(|(_, e)| **e == Seen::Resolved)
        .map(|(i, _)| i)
        .collect();
    assert_eq!(resolved.len(), 1, "exactly one TracksResolved: {seen:?}");
    let last_added = seen
        .iter()
        .rposition(|e| matches!(e, Seen::Added(..)))
        .unwrap();
    assert!(resolved[0] > last_added, "after every TrackAdded");
    assert!(
        seen.contains(&Seen::Sample(1)) && seen.contains(&Seen::Sample(2)),
        "the promoted tracks' samples flow: {seen:?}"
    );
}
/// Round-3 audit A (late resolve): the stepped-over head still resolves
/// when its frames arrive. It is promoted with a `TrackAdded` (a later id)
/// and its backlog, and `TracksResolved` fires AGAIN so a consumer learns
/// of the new track (multimux emits `TracksChanged` on that signal).
#[test]
fn stepped_over_head_resolving_late_is_promoted_and_rearms_the_signal() {
    let garbage: Vec<Vec<u8>> = (0..PROBE_HEAD_BLOCK_AUS as usize + 20)
        .map(|_| alloc::vec![0xBBu8; 3])
        .collect();
    let real = mp2_frame(1);
    let mut head = garbage;
    head.extend((0..4).map(|_| real.clone()));
    let ts = silent_head_ts(0x04, &head, 0x7F, |n| alloc::vec![n as u8; 32], 40);
    let seen = seen_events(&ts);
    assert_eq!(added(&seen), vec![(0x0101, 1), (0x0100, 2)], "{seen:?}");
    let resolved: Vec<usize> = seen
        .iter()
        .enumerate()
        .filter(|(_, e)| **e == Seen::Resolved)
        .map(|(i, _)| i)
        .collect();
    let head_added = seen
        .iter()
        .position(|e| *e == Seen::Added(0x0100, 2))
        .unwrap();
    assert_eq!(
        resolved.len(),
        2,
        "fires again after the late promotion: {seen:?}"
    );
    assert!(resolved[0] < head_added && resolved[1] > head_added);
    assert!(
        seen.contains(&Seen::Sample(2)),
        "the late track's samples flow"
    );
}
/// Round-4 audit 1: a video PID declared in the PMT that never sends a
/// packet no longer holds the audio back forever, but is stepped over only
/// once the audio behind it has parked `SILENT_HEAD_PARKED_BYTES`, not a
/// packet earlier.
#[test]
fn declared_but_absent_video_does_not_block_audio() {
    let ts = silent_head_ts(
        STREAM_TYPE_AVC,
        &[],
        STREAM_TYPE_AAC_ADTS,
        adts_frame,
        FLOOD_PAST_CRITERION,
    );
    let seen = seen_events(&ts);
    assert_eq!(added(&seen), vec![(0x0101, 1)], "{seen:?}");
    assert!(seen.contains(&Seen::Resolved), "TracksResolved fires");
    assert!(seen.contains(&Seen::Sample(1)), "audio samples flow");
    // Exactly at the criterion: the announcing push is the one that took
    // the parked bytes from below to at-or-above it.
    let (_, before) = first_announce(&ts).expect("audio announced");
    assert!(
        before < SILENT_HEAD_PARKED_BYTES && before + 512 >= SILENT_HEAD_PARKED_BYTES,
        "announced with {before} parked bytes, criterion {SILENT_HEAD_PARKED_BYTES}"
    );
    // Below the criterion (past the old 8192-packet bound) the head blocks.
    let early = silent_head_ts(
        STREAM_TYPE_AVC,
        &[],
        STREAM_TYPE_AAC_ADTS,
        adts_frame,
        FLOOD_BELOW_CRITERION,
    );
    assert!(first_announce(&early).is_none());
}
/// Round-4 audit 1 (the regression): a video whose first packet arrives
/// after 9000 TS packets of other traffic (past the old 8192-packet bound,
/// well below the parked-bytes criterion) is still track 1, with the audio
/// announced after it.
#[test]
fn late_video_after_8192_stream_packets_keeps_track_one() {
    let frames: Vec<Vec<u8>> = (0..4).map(|_| mp2_frame(1)).collect();
    let ts = silent_head_ts(0x04, &frames, STREAM_TYPE_AAC_ADTS, adts_frame, 9000);
    let seen = seen_events(&ts);
    assert_eq!(added(&seen), vec![(0x0100, 1), (0x0101, 2)], "{seen:?}");
}
/// The bound must not cost a slow-but-present head its place. A head whose
/// first packet arrives after 5000 packets of other traffic is track 1; one
/// that is silent past the criterion is stepped over (later id) but still
/// announced when its frames do arrive.
#[test]
fn slow_but_present_head_keeps_track_one_and_a_late_one_is_still_announced() {
    let frames: Vec<Vec<u8>> = (0..4).map(|_| mp2_frame(1)).collect();
    let slow = silent_head_ts(0x04, &frames, STREAM_TYPE_AAC_ADTS, adts_frame, 5000);
    assert_eq!(
        added(&seen_events(&slow)),
        vec![(0x0100, 1), (0x0101, 2)],
        "present before the bound: PMT order"
    );
    let late = silent_head_ts(
        0x04,
        &frames,
        STREAM_TYPE_AAC_ADTS,
        adts_frame,
        FLOOD_PAST_CRITERION,
    );
    let seen = seen_events(&late);
    assert_eq!(
        added(&seen),
        vec![(0x0101, 1), (0x0100, 2)],
        "silent past the criterion: stepped over, announced when it arrives: {seen:?}"
    );
}
/// A head that has delivered ANY payload keeps blocking past the parked-bytes
/// criterion, exactly as in 0.26.0: an AVC head that sent three PES of
/// garbage (never any parameter sets) before a flood of 25 000 audio packets
/// is not a silent head, so only the byte cap can release the audio.
#[test]
fn present_but_unresolved_video_head_still_blocks_past_the_silent_bound() {
    let head = Pid::from_const(0x0100);
    let flood = Pid::from_const(0x0101);
    let mut ts = psi_section_packets(PAT_PID_UNDER_TEST, 0, 0x00, &pat_body());
    ts.extend(psi_section_packets(
        PMT_PID_UNDER_TEST,
        0,
        0x02,
        &pmt_body_multi(&[(head, STREAM_TYPE_AVC), (flood, STREAM_TYPE_AAC_ADTS)]),
    ));
    let mut cc = 0u8;
    for i in 0..3 {
        let pes = pes_packet(
            ES_STREAM_ID_MPEG_AUDIO,
            CARRY_BASE_PTS_90K + i as i64 * 2160,
            None,
            &[0xBB; 3],
        );
        let packets = pes_packets(head, cc, &pes);
        cc = cc.wrapping_add((packets.len() / TS_PACKET_SIZE) as u8);
        ts.extend_from_slice(&packets);
    }
    let mut fcc = 0u8;
    for n in 0..FLOOD_PAST_CRITERION / 2 {
        let pes = pes_packet(
            ES_STREAM_ID_MPEG_AUDIO,
            CARRY_BASE_PTS_90K + n as i64 * 1920,
            None,
            &adts_frame(n),
        );
        let packets = pes_packets(flood, fcc, &pes);
        fcc = fcc.wrapping_add((packets.len() / TS_PACKET_SIZE) as u8);
        ts.extend_from_slice(&packets);
    }
    let mut demux = StreamingTsDemux::new(test_limits());
    let mut parked = 0usize;
    for chunk in ts.chunks(TS_PACKET_SIZE) {
        demux.feed(chunk).expect("valid timing");
        parked = parked.max(demux.streams.get(&flood).map_or(0, |s| s.backlog_bytes));
    }
    assert!(
        parked >= SILENT_HEAD_PARKED_BYTES,
        "the audio parked past the criterion ({parked})"
    );
    assert!(
        live_track_added_pids(&ts).is_empty(),
        "a head that has sent data is not a silent head"
    );
}
/// Round-4 audit 3: `finish()` abandoning a stepped-over head must remove
/// it from `skipped` (the two sets are summed by `TracksResolved`).
#[test]
fn finish_abandoning_a_skipped_head_keeps_resolved_and_skipped_disjoint() {
    let garbage: Vec<Vec<u8>> = (0..4).map(|_| alloc::vec![0xBBu8; 3]).collect();
    let ts = silent_head_ts(
        STREAM_TYPE_AVC,
        &garbage,
        STREAM_TYPE_AAC_ADTS,
        adts_frame,
        FLOOD_PAST_CRITERION,
    );
    let mut demux = StreamingTsDemux::new(test_limits());
    demux.feed(&ts).expect("valid timing");
    assert!(
        demux.skipped.contains(&Pid::from_const(0x0100)),
        "the silent head was stepped over"
    );
    demux.finish().expect("valid timing");
    assert!(
        demux.resolved.contains(&Pid::from_const(0x0100)),
        "finish abandoned the head"
    );
    assert!(
        demux.resolved.is_disjoint(&demux.skipped),
        "resolved {:?} and skipped {:?} double-count",
        demux.resolved,
        demux.skipped
    );
}
/// Round-3 audit C: a PMT-version removal of an E-AC-3 track that is
/// holding back its final access unit (dependent-substream hold-back,
/// #1186) must emit that whole access unit before `TrackRemoved`.
#[test]
fn removing_an_eac3_track_flushes_the_held_final_access_unit() {
    let au = test_harness::ac3::seven_one_eac3_es();
    let k = 6usize;
    let mut ts = eac3_pes_ts(&vec![au; k]);
    // PMT version 1 declaring nothing: the track is removed. The first PMT
    // took one packet, so its counter continues at 1.
    let mut empty_pmt = Vec::new();
    empty_pmt.extend_from_slice(&0xE000u16.to_be_bytes());
    empty_pmt.extend_from_slice(&0xF000u16.to_be_bytes());
    ts.extend(psi_section_packets_versioned(
        PMT_PID_UNDER_TEST,
        1,
        0x02,
        PROGRAM_NUMBER_UNDER_TEST,
        1,
        &empty_pmt,
    ));
    let seen = seen_events(&ts);
    let removed = seen
        .iter()
        .position(|e| matches!(e, Seen::Removed(_)))
        .expect("TrackRemoved");
    let before = seen[..removed]
        .iter()
        .filter(|e| matches!(e, Seen::Sample(_)))
        .count();
    assert_eq!(
        before, k,
        "every whole PES, including the held final AU, is emitted before removal: {seen:?}"
    );
}
/// A CRC-valid PMT whose body does not parse must not consume its
/// `version_number`: the intact repeat of that same version still applies.
#[test]
fn unparseable_pmt_version_is_retried_when_its_intact_repeat_arrives() {
    let mut input = Vec::new();
    for _ in 0..mpeg_ts::resync::LOCK_CONFIRMATIONS + 1 {
        input.extend_from_slice(&null_packet());
    }
    input.extend_from_slice(&psi_section_packets(
        PAT_PID_UNDER_TEST,
        0,
        TABLE_ID_PAT,
        &pat_body(),
    ));
    let no_program_info = [0xE0u8, 0x00];
    input.extend_from_slice(&psi_section_packets_versioned(
        PMT_PID_UNDER_TEST,
        0,
        TABLE_ID_PMT,
        PROGRAM_NUMBER_UNDER_TEST,
        1,
        &no_program_info,
    ));
    input.extend_from_slice(&psi_section_packets_versioned(
        PMT_PID_UNDER_TEST,
        1,
        TABLE_ID_PMT,
        PROGRAM_NUMBER_UNDER_TEST,
        1,
        &pmt_body(ES_PID_UNDER_TEST, STREAM_TYPE_PES_PRIVATE),
    ));
    let mut demux = StreamingTsDemux::new(test_limits());
    demux.feed(&input).expect("valid timing");
    assert!(
        demux.es_seen.contains(&ES_PID_UNDER_TEST),
        "the intact repeat of the unparseable version must be applied"
    );
}
/// Round-3 audit F: a track promoted from an unverified, broken-chain first
/// frame announces no dependent substream (`dec3` 5.1), but once a
/// dependent frame is SEEN the hold-back is on, so a dependent frame that
/// begins a later PES joins its access unit instead of being orphaned.
#[test]
fn observed_dependent_substream_enables_the_hold_back() {
    let au = test_harness::ac3::seven_one_eac3_es();
    let ind_len = {
        let f = Ec3SyncframeInfo::from_es_all(&au);
        (f[0].frmsiz() as usize + 1) * 2
    };
    let (ind, dep) = (au[..ind_len].to_vec(), au[ind_len..].to_vec());
    let mut lossy = ind.clone();
    lossy.extend_from_slice(&[0x43, 0x8B, 0x88, 0xBC, 0xA9, 0xB4, 0x00, 0x15]);
    let payloads = alloc::vec![
        lossy,
        [au.clone(), au.clone()].concat(),
        ind.clone(),
        [dep, au.clone()].concat(),
        au.clone(),
        au.clone(),
        au.clone(),
    ];
    let ts = single_es_pes_ts(STREAM_TYPE_EAC3, &payloads);
    let mut demux = StreamingTsDemux::new(test_limits());
    demux.feed(&ts).expect("valid timing");
    demux.finish().expect("valid timing");
    let mut samples: Vec<Vec<u8>> = Vec::new();
    while let Some(ev) = demux.poll_event() {
        match ev {
            DemuxEvent::TrackAdded(spec) => {
                let CodecConfig::Eac3 { config, .. } = spec.config else {
                    panic!("E-AC-3");
                };
                assert!(
                    config.substreams[0].chan_loc.is_none(),
                    "precondition: promoted without a dependent substream"
                );
            }
            DemuxEvent::Sample { sample, .. } => samples.push(sample.data.to_vec()),
            _ => {}
        }
    }
    assert_eq!(samples[0], ind, "the broken-chain first frame");
    assert!(samples.len() >= 6, "{}", samples.len());
    for (n, s) in samples.iter().enumerate().skip(1) {
        assert_eq!(
            s, &au,
            "sample {n} must be a whole independent+dependent AU"
        );
    }
}
/// Round-3 audit D: an E-AC-3 probe fed one byte per PES (large frames, so
/// the held window grows to tens of KiB) re-walked the whole window per PES.
/// The walk is gated after `EAC3_PROBE_FULL_WALKS`, bounding the work: an
/// independent frame followed by a chain of dependents that never completes
/// an access unit costs a bounded number of walks (ungated: one per byte,
/// ~30 000), and a stream that DOES complete (the next independent frame
/// arrives) still resolves under the gate.
#[test]
fn eac3_probe_rewalk_is_bounded_for_tiny_pes() {
    let real = {
        let path = test_fixtures::path("ts/dolby/eac3.ts");
        let ts = std::fs::read(path).expect("committed Dolby E-AC-3 capture");
        let media = crate::collect::media_from_ts(&ts).expect("demux real E-AC-3");
        media.tracks[0].samples[0].data.to_vec()
    };
    let run = |es: &[u8]| {
        let payloads: Vec<Vec<u8>> = es.chunks(1).map(<[u8]>::to_vec).collect();
        let ts = single_es_pes_ts(STREAM_TYPE_EAC3, &payloads);
        let mut demux = StreamingTsDemux::new(test_limits());
        demux.feed(&ts).expect("valid timing");
        let walks = demux.streams[&ES_PID_UNDER_TEST].probe_walks;
        let mut tracks = 0;
        while let Some(ev) = demux.poll_event() {
            tracks += usize::from(matches!(ev, DemuxEvent::TrackAdded(_)));
        }
        (walks, tracks)
    };
    // Never completes: one independent frame, then dependents forever.
    let mut endless = real.clone();
    for n in 0..40 {
        endless.extend(eac3_dependent_frame_sized(n, 2048));
    }
    let (walks, _) = run(&endless);
    assert!(
        walks < 4096 + 256,
        "{walks} full window walks for {} one-byte PES",
        endless.len()
    );
    // Completes: the next access unit's independent frame arrives. The
    // window passes the gate (> 4096 bytes) and the track still resolves.
    let mut complete = real.clone();
    for n in 0..8 {
        complete.extend(eac3_dependent_frame_sized(n, 2048));
    }
    complete.extend_from_slice(&real);
    complete.extend(eac3_dependent_frame_sized(9, 2048));
    let (walks, tracks) = run(&complete);
    assert!(walks > 4096, "the gate was exercised: {walks}");
    assert_eq!(tracks, 1, "the track resolves under the gate");
}
