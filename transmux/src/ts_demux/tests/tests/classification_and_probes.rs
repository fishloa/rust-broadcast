use broadcast_bitstream::nal::{
    AVC_NAL_PPS, AVC_NAL_SPS, HEVC_PPS_NUT as H265_NAL_PPS, HEVC_SPS_NUT as H265_NAL_SPS,
    HEVC_VPS_NUT as H265_NAL_VPS, NAL_TYPE_MASK, parameter_set_is_valid,
};

#[test]
fn a_stamp_exactly_half_the_clock_ahead_unwraps_forward() {
    let half = broadcast_common::clock33::WRAP_33BIT_HALF;
    assert_eq!(unwrap_ts(100, 100, 100 + half), i128::from(100 + half));
    assert_eq!(
        unwrap_ts(i128::from(100 + half), 100 + half, 100),
        i128::from(100 + 2 * half)
    );
}
use super::*;
use crate::ir::DataIdentity;
use broadcast_bitstream::MpegAudioFrameHeader;
use broadcast_bitstream::aac_asc::{ADTS_CRC_SIZE, parse_adts_header};
use broadcast_bitstream::dts_core::DTS_CORE_SYNC_WORD;
use broadcast_core::Parse;

use broadcast_core::timescale::Timescale;

/// The PES unit bound the former library constant enforced, kept by the
/// tests that pin the overflow behaviour a caller can still ask for.
const TEST_PES_CAP: usize = 4 * 1024 * 1024;
const TEST_PES_CAP_NZ: NonZeroUsize = NonZeroUsize::new(TEST_PES_CAP).unwrap();

use test_harness::values::timescale;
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

/// Bytes of TS payload each crafted payload-only packet contributes
/// (188 − 4-byte TS header, adaptation_field_control = payload-only).
const PACKET_PAYLOAD_LEN: usize = TS_PACKET_SIZE - 4;

/// One valid payload-only TS packet on `pid` (no adaptation field), payload
/// filled with stuffing. `cc` is the 4-bit continuity counter.
fn payload_only_packet(pid: Pid, cc: u8) -> [u8; TS_PACKET_SIZE] {
    let mut p = [0xFFu8; TS_PACKET_SIZE];
    p[0] = 0x47; // sync_byte
    p[1] = ((pid.value() >> 8) as u8) & PID_HI_MASK; // pusi=0, priority=0, PID hi
    p[2] = (pid.value() & 0xFF) as u8; // PID lo
    p[3] = 0x10 | (cc & 0x0F); // AFC=01 (payload only) + continuity counter
    p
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

/// Bytes of long-form section header between the 3-byte
/// `table_id`/`section_length` prefix and the table body:
/// `table_id_extension`(2) + `version`(1) + `section_number`(1) +
/// `last_section_number`(1) -- ISO/IEC 13818-1 §2.4.4.1.
const SECTION_BODY_PREFIX_LEN: usize = 5;

/// PES `stream_id` for an H.264 video elementary stream (ISO/IEC
/// 13818-1 Table 2-22).
pub(crate) const ES_STREAM_ID_VIDEO: u8 = 0xE0;

/// Wrap `au` in a PES packet that carries **no** timing at all:
/// `PTS_DTS_flags == '00'` and an empty `PES_header_data_length`
/// (ISO/IEC 13818-1 §2.4.3.7).
fn pes_packet_untimed(stream_id: u8, au: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&[0x00, 0x00, 0x01, stream_id]);
    let payload_len = au.len() + 3;
    out.extend_from_slice(&(payload_len as u16).to_be_bytes());
    out.push(0x80); // '10' marker, not scrambled
    out.push(0x00); // PTS_DTS_flags = '00'
    out.push(0x00); // PES_header_data_length = 0
    out.extend_from_slice(au);
    out
}

/// `stream_id` for `private_stream_1` (ISO/IEC 13818-1 Table 2-22) —
/// what a `stream_type` 0x06 PES uses.
const ES_STREAM_ID_PRIVATE_DATA: u8 = 0xBD;

/// One 300-byte access unit payload (fits in two TS packets).
fn data_au(seed: usize) -> Vec<u8> {
    (0..300).map(|i| ((i + seed) & 0xFF) as u8).collect()
}

/// Access unit A for the CC-gap test.
fn long_data_au() -> Vec<u8> {
    data_au(0)
}

/// Access unit B for the CC-gap test — different bytes, so a delivered
/// sample is unambiguously one or the other.
fn long_data_au_alt() -> Vec<u8> {
    data_au(0x55)
}

/// A PES carrying `au` with **no** timing and `PES_packet_length == 0`
/// (unbounded — the ordinary video form, ISO/IEC 13818-1 §2.4.3.7).
fn unbounded_pes(stream_id: u8, au: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&[0x00, 0x00, 0x01, stream_id]);
    out.extend_from_slice(&0u16.to_be_bytes()); // PES_packet_length = 0
    out.push(0x80); // '10' marker, not scrambled
    out.push(0x00); // PTS_DTS_flags = '00'
    out.push(0x00); // PES_header_data_length = 0
    out.extend_from_slice(au);
    out
}

/// A PES carrying `au` with no timing at all (`PTS_DTS_flags == '00'`).
fn untimed_pes(stream_id: u8, au: &[u8]) -> Vec<u8> {
    pes_packet_untimed(stream_id, au)
}

/// PES `stream_id` for a private_stream_1-carried audio elementary
/// stream (ISO/IEC 13818-1 Table 2-22) — the demux only requires a
/// well-formed PES header, not a particular stream_id.
const ES_STREAM_ID_AUDIO: u8 = 0xBD;

/// Encode a 33-bit PTS/DTS field (ISO/IEC 13818-1 §2.4.3.7) with the
/// given 4-bit prefix (`0010` for PTS-only, `0011` for PTS in a
/// both-present pair, `0001` for DTS).
fn encode_ts_field(prefix: u8, value: i64) -> [u8; 5] {
    broadcast_common::clock33::pack_marked(value as u64, prefix)
}

/// Wrap `au` in a PES packet with a PTS, and a DTS too when `dts` is
/// `Some` (`PTS_DTS_flags` `10` / `11` — ISO/IEC 13818-1 §2.4.3.7).
pub(crate) fn pes_packet(stream_id: u8, pts: i64, dts: Option<i64>, au: &[u8]) -> Vec<u8> {
    let header_data_len = if dts.is_some() { 10 } else { 5 };
    let mut out = Vec::new();
    out.extend_from_slice(&[0x00, 0x00, 0x01, stream_id]);
    let payload_len = au.len() + 3 + header_data_len;
    // A video access unit too long for the 16-bit field is sent unbounded
    // (`PES_packet_length == 0`, ISO/IEC 13818-1 §2.4.3.7) rather than
    // wrapped, which would silently truncate it.
    out.extend_from_slice(&u16::try_from(payload_len).unwrap_or(0).to_be_bytes());
    out.push(0x80); // '10' marker, not scrambled
    out.push(if dts.is_some() { 0xC0 } else { 0x80 });
    out.push(header_data_len as u8);
    if let Some(d) = dts {
        out.extend_from_slice(&encode_ts_field(0b0011, pts));
        out.extend_from_slice(&encode_ts_field(0b0001, d));
    } else {
        out.extend_from_slice(&encode_ts_field(0b0010, pts));
    }
    out.extend_from_slice(au);
    out
}

/// PID/table constants for [`probe_sync_scan_work_is_linear_in_the_input_not_quadratic`].
pub(crate) const PAT_PID_UNDER_TEST: Pid = Pid::from_const(0x0000);
pub(crate) const PMT_PID_UNDER_TEST: Pid = Pid::from_const(0x1000);
pub(crate) const ES_PID_UNDER_TEST: Pid = Pid::from_const(0x1100);
/// PMT `program_number` for the one-program PAT below.
const PROGRAM_NUMBER_UNDER_TEST: u16 = 1;

/// PAT section body (ISO/IEC 13818-1 Table 2-30): one program. Returned
/// without the 8-byte section header and without the CRC, which
/// [`psi_section_packets`] adds.
pub(crate) fn pat_body() -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&PROGRAM_NUMBER_UNDER_TEST.to_be_bytes());
    body.extend_from_slice(&(0xE000 | PMT_PID_UNDER_TEST.value()).to_be_bytes());
    body
}

/// PMT section body (ISO/IEC 13818-1 Table 2-33): one elementary stream.
pub(crate) fn pmt_body(es_pid: Pid, stream_type: u8) -> Vec<u8> {
    pmt_body_with_pcr_pid(es_pid, stream_type, Pid::from_const(0))
}

/// A PMT body with **two** elementary streams, declaring `pcr_pid` as the
/// program's `PCR_PID` (§2.4.4.9 Table 2-33) — the A/V program shape the
/// multi-PID discontinuity tests need.
fn pmt_body_two_es_with_pcr_pid(
    video_pid: Pid,
    video_type: u8,
    audio_pid: Pid,
    audio_type: u8,
    pcr_pid: Pid,
) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&(0xE000 | pcr_pid.value()).to_be_bytes());
    body.extend_from_slice(&0xF000u16.to_be_bytes()); // program_info_length 0
    for (pid, stream_type) in [(video_pid, video_type), (audio_pid, audio_type)] {
        body.push(stream_type);
        body.extend_from_slice(&(0xE000 | pid.value()).to_be_bytes());
        body.extend_from_slice(&0xF000u16.to_be_bytes()); // ES_info_length 0
    }
    body
}

/// A PMT body declaring `pcr_pid` as the program's `PCR_PID`
/// (§2.4.4.9 Table 2-33) — what a real multiplexer sets to the video PID
/// (or a dedicated PCR PID).
fn pmt_body_with_pcr_pid(es_pid: Pid, stream_type: u8, pcr_pid: Pid) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&(0xE000 | pcr_pid.value()).to_be_bytes());
    body.extend_from_slice(&0xF000u16.to_be_bytes()); // reserved + program_info_length 0
    body.push(stream_type);
    body.extend_from_slice(&(0xE000 | es_pid.value()).to_be_bytes());
    body.extend_from_slice(&0xF000u16.to_be_bytes()); // reserved + ES_info_length 0
    body
}

/// Wrap `body` in a long-form PSI section (header + CRC_32) and packetise
/// it onto `pid` with `pusi` set on the first packet. The CRC_32 is
/// computed by the workspace's own `CRC-32/MPEG-2` so the section passes
/// [`mpeg_ts::section::crc_ok`].
pub(crate) fn psi_section_packets(pid: Pid, cc0: u8, table_id: u8, body: &[u8]) -> Vec<u8> {
    psi_section_packets_for(pid, cc0, table_id, PROGRAM_NUMBER_UNDER_TEST, body)
}

/// As [`psi_section_packets`], but with an explicit `table_id_extension`
/// — the `program_number` for a PAT's entries and for a PMT's own header —
/// so a multi-program multiplex can be built.
fn psi_section_packets_for(
    pid: Pid,
    cc0: u8,
    table_id: u8,
    table_id_extension: u16,
    body: &[u8],
) -> Vec<u8> {
    psi_section_packets_versioned(pid, cc0, table_id, table_id_extension, 0, body)
}

/// As [`psi_section_packets_for`], with an explicit 5-bit `version_number`.
fn psi_section_packets_versioned(
    pid: Pid,
    cc0: u8,
    table_id: u8,
    table_id_extension: u16,
    version: u8,
    body: &[u8],
) -> Vec<u8> {
    let mut section = Vec::new();
    let section_length = (SECTION_BODY_PREFIX_LEN + body.len() + CRC32_LEN) as u16;
    section.push(table_id);
    section.push(SECTION_SYNTAX_INDICATOR_BIT | (section_length >> 8) as u8);
    section.push(section_length as u8);
    // table_id_extension / version / current_next / section numbers.
    section.extend_from_slice(&table_id_extension.to_be_bytes());
    section.push(0xC1 | (version << 1)); // reserved '11', version, current_next 1
    section.push(0x00); // section_number
    section.push(0x00); // last_section_number
    section.extend_from_slice(body);
    let crc = broadcast_common::crc32_mpeg2::compute(&section);
    section.extend_from_slice(&crc.to_be_bytes());
    // A section starts with a `pointer_field` (§2.4.3.4 Table 2-6: the
    // number of bytes before the first section start in this packet's
    // payload) — here 0, i.e. the section begins immediately.
    let mut packetised = Vec::with_capacity(section.len() + 1);
    packetised.push(0x00);
    packetised.extend_from_slice(&section);
    pes_packets(pid, cc0, &packetised)
}

/// Packetise `payload` like [`pes_packets`], but with an 8-byte adaptation
/// field whose `discontinuity_indicator` is set on the **first** packet
/// (§2.4.3.4 Table 2-6). Used to build the "source says the stream broke
/// here" packet a real multiplexer emits.
fn pes_packets_with_discontinuity(pid: Pid, cc0: u8, payload: &[u8]) -> Vec<u8> {
    /// Adaptation-field bytes *after* the length byte: the flags byte plus
    /// stuffing.
    const AF_LEN: usize = 8;
    /// First payload byte: 4-byte TS header + the length byte + the field.
    const PAYLOAD_START: usize = 4 + 1 + AF_LEN;
    let first_take = (TS_PACKET_SIZE - PAYLOAD_START).min(payload.len());
    let mut out = Vec::new();
    let mut p = [0xFFu8; TS_PACKET_SIZE];
    p[0] = 0x47;
    p[1] = ((pid.value() >> 8) as u8 & PID_HI_MASK) | 0x40; // pusi
    p[2] = (pid.value() & 0xFF) as u8;
    p[3] = 0x30 | (cc0 & 0x0F); // afc = '11'
    p[4] = AF_LEN as u8;
    p[5] = 0x80; // discontinuity_indicator = 1
    p[6..PAYLOAD_START].fill(0xFF); // stuffing
    p[PAYLOAD_START..PAYLOAD_START + first_take].copy_from_slice(&payload[..first_take]);
    out.extend_from_slice(&p);
    // The remainder is a *continuation*, never a new unit start.
    out.extend_from_slice(&continuation_packets(
        pid,
        cc0.wrapping_add(1),
        &payload[first_take..],
    ));
    out
}

/// Packetise `payload` as **continuation** packets (`pusi` clear),
/// `0xFF`-stuffed, counters incrementing from `cc0`.
fn continuation_packets(pid: Pid, cc0: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut off = 0usize;
    let mut cc = cc0;
    while off < payload.len() {
        let take = (payload.len() - off).min(TS_PACKET_SIZE - 4);
        let mut p = [0xFFu8; TS_PACKET_SIZE];
        p[0] = 0x47;
        p[1] = (pid.value() >> 8) as u8 & PID_HI_MASK;
        p[2] = (pid.value() & 0xFF) as u8;
        p[3] = 0x10 | (cc & 0x0F);
        p[4..4 + take].copy_from_slice(&payload[off..off + take]);
        out.extend_from_slice(&p);
        off += take;
        cc = cc.wrapping_add(1);
    }
    out
}

/// Packetise `payload` onto `pid`, `payload_unit_start` set on the first
/// 188-byte packet only, CC incrementing from `cc0`, `0xFF` stuff.
pub(crate) fn pes_packets(pid: Pid, cc0: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut off = 0usize;
    let mut first = true;
    let mut cc = cc0;
    while off < payload.len() {
        let take = (payload.len() - off).min(TS_PACKET_SIZE - 4);
        let mut p = [0xFFu8; TS_PACKET_SIZE];
        p[0] = 0x47;
        p[1] = ((pid.value() >> 8) as u8 & PID_HI_MASK) | if first { 0x40 } else { 0x00 };
        p[2] = (pid.value() & 0xFF) as u8;
        p[3] = 0x10 | (cc & 0x0F);
        p[4..4 + take].copy_from_slice(&payload[off..off + take]);
        out.extend_from_slice(&p);
        off += take;
        first = false;
        cc = cc.wrapping_add(1);
    }
    out
}

/// Like [`pes_packets`], but the final packet is stuffed with an
/// adaptation field the way a real muxer ends a PES, so a payload that does
/// not fill 184 bytes marks the unit's end.
fn pes_packets_af_stuffed(pid: Pid, cc0: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut off = 0usize;
    let mut first = true;
    let mut cc = cc0;
    while off < payload.len() {
        let take = (payload.len() - off).min(TS_PACKET_SIZE - 4);
        let mut p = [0xFFu8; TS_PACKET_SIZE];
        p[0] = 0x47;
        p[1] = ((pid.value() >> 8) as u8 & PID_HI_MASK) | if first { 0x40 } else { 0x00 };
        p[2] = (pid.value() & 0xFF) as u8;
        if take == TS_PACKET_SIZE - 4 {
            p[3] = 0x10 | (cc & 0x0F);
            p[4..4 + take].copy_from_slice(&payload[off..off + take]);
        } else {
            let af_len = TS_PACKET_SIZE - 4 - 1 - take;
            p[3] = 0x30 | (cc & 0x0F);
            p[4] = af_len as u8;
            if af_len > 0 {
                p[5] = 0x00;
            }
            let start = 5 + af_len;
            p[start..start + take].copy_from_slice(&payload[off..off + take]);
        }
        out.extend_from_slice(&p);
        off += take;
        first = false;
        cc = cc.wrapping_add(1);
    }
    out
}

/// Mux a never-resolving head PID (rank 0) followed by `data_pids` opaque
/// data PIDs (each resolves on its first access unit), `video_aus` access
/// units on the head and `data_aus` on each data PID. The head is H.264
/// with every sample non-sync (no SPS/PPS ever carried) unless
/// `audio_head`, in which case it is an MPEG-2 audio (`stream_type` 0x04)
/// PID whose payload never carries a frame sync.
/// With `resolve_last` the final head access unit is a sync sample, so a
/// *video* head does resolve (on the second-to-last access unit: the last one
/// flushes the one-behind PES).
fn stalled_head_ts(
    video_aus: u32,
    data_pids: usize,
    data_aus: u32,
    audio_head: bool,
    resolve_last: bool,
) -> Vec<u8> {
    use crate::collect::{Collected as Media, CollectedTrack as Track};
    use crate::pipeline::{CodecConfig, DataCarriage, Sample, TrackSpec};
    use crate::rtp_sdp::avc_config_from_sprop;

    let frame_dur = VIDEO_TIMESCALE.get() / 30;
    let avc = avc_config_from_sprop("Z0IAKeKQFAe2AtwEBAaQeJEV,aM48gA==").unwrap();
    let video_samples: Vec<Sample> = (0..video_aus)
        .map(|i| {
            let sync = resolve_last && i + 2 == video_aus;
            let nal = if audio_head {
                alloc::vec![0xBBu8; 3]
            } else {
                alloc::vec![0x41u8, 0xAA, 0xBB]
            };
            let mut data = if audio_head {
                Vec::new()
            } else {
                (nal.len() as u32).to_be_bytes().to_vec()
            };
            data.extend_from_slice(&nal);
            let dts = i64::from(i) * i64::from(frame_dur);
            Sample::new(data, Some(dts), Some(dts), Some(frame_dur), sync)
        })
        .collect::<Result<Vec<_>>>()
        .expect("valid timing");
    let head_config = if audio_head {
        CodecConfig::Data {
            identity: DataIdentity::Ts {
                stream_type: 0x04,
                descriptors: Vec::new(),
                carriage: DataCarriage::Pes,
            },
        }
    } else {
        CodecConfig::Avc {
            config: avc,
            width: 0,
            height: 0,
        }
    };
    let mut tracks = vec![Track::new(
        TrackSpec::new(TrackId::new(1), VIDEO_TIMESCALE, head_config),
        video_samples,
    )];
    for k in 0..data_pids {
        let samples: Vec<Sample> = (0..data_aus)
            .map(|i| {
                let dts = i64::from(i) * i64::from(frame_dur);
                Sample::new(
                    alloc::vec![0xBBu8; 32],
                    Some(dts),
                    Some(dts),
                    Some(frame_dur),
                    true,
                )
            })
            .collect::<Result<Vec<_>>>()
            .expect("valid timing");
        tracks.push(Track::new(
            TrackSpec::new(
                TrackId::new(2 + k as u32),
                VIDEO_TIMESCALE,
                CodecConfig::Data {
                    identity: DataIdentity::Ts {
                        stream_type: 0x7F,
                        descriptors: Vec::new(),
                        carriage: DataCarriage::Pes,
                    },
                },
            ),
            samples,
        ));
    }
    crate::ts_mux::mux_media_with(
        &Media::new(tracks, VIDEO_TIMESCALE),
        Some(crate::DEFAULT_PSI_INTERVAL),
    )
    .expect("mux to TS")
}

/// TrackAdded source PIDs seen while feeding `ts` (no `finish()`: a live
/// feed never ends).
fn live_track_added_pids(ts: &[u8]) -> Vec<u16> {
    let mut demux = StreamingTsDemux::new(test_limits());
    let mut pids = Vec::new();
    for chunk in ts.chunks(TS_PACKET_SIZE * 16) {
        demux.feed(chunk).expect("valid timing");
        while let Some(ev) = demux.poll_event() {
            if let DemuxEvent::TrackAdded(spec) = ev {
                pids.push(spec.source_pid.map_or(0, |p| p.value()));
            }
        }
    }
    pids
}

/// A one-program TS whose only PID is an E-AC-3 stream (`stream_type` 0x87)
/// with one PES per element of `payloads`.
fn eac3_pes_ts(payloads: &[Vec<u8>]) -> Vec<u8> {
    single_es_pes_ts(STREAM_TYPE_EAC3, payloads)
}

/// A one-program TS whose only PID has `stream_type`, one PES (private
/// stream 1, stamped) per element of `payloads`.
fn single_es_pes_ts(stream_type: u8, payloads: &[Vec<u8>]) -> Vec<u8> {
    let mut ts = psi_section_packets(PAT_PID_UNDER_TEST, 0, 0x00, &pat_body());
    ts.extend(psi_section_packets(
        PMT_PID_UNDER_TEST,
        0,
        0x02,
        &pmt_body(ES_PID_UNDER_TEST, stream_type),
    ));
    let mut cc = 0u8;
    for (n, es) in payloads.iter().enumerate() {
        let pts = 90_000u64 + 2_880 * n as u64;
        let mut pes = alloc::vec![0, 0, 1, 0xBD];
        pes.extend_from_slice(&((3 + 5 + es.len()) as u16).to_be_bytes());
        pes.extend_from_slice(&[0x80, 0x80, 5]);
        pes.push(0x21 | ((pts >> 29) as u8 & 0x0E));
        pes.push((pts >> 22) as u8);
        pes.push(0x01 | ((pts >> 14) as u8 & 0xFE));
        pes.push((pts >> 7) as u8);
        pes.push(0x01 | ((pts << 1) as u8 & 0xFE));
        pes.extend_from_slice(es);
        ts.extend(pes_packets(ES_PID_UNDER_TEST, cc, &pes));
        cc = cc.wrapping_add(pes.len().div_ceil(TS_PACKET_SIZE - 4) as u8);
    }
    ts
}

/// E-AC-3 `TrackAdded`s seen feeding `ts` live (no `finish()`).
fn live_eac3_tracks(ts: &[u8]) -> usize {
    let mut demux = StreamingTsDemux::new(test_limits());
    demux.feed(ts).expect("valid timing");
    let mut n = 0;
    while let Some(ev) = demux.poll_event() {
        if let DemuxEvent::TrackAdded(spec) = ev
            && matches!(spec.config, CodecConfig::Eac3 { .. })
        {
            n += 1;
        }
    }
    n
}

/// `dec3.bsmod` of the first (only) track of `ts`, live (no `finish()`).
fn live_eac3_bsmod(ts: &[u8]) -> Option<u8> {
    let mut demux = StreamingTsDemux::new(test_limits());
    demux.feed(ts).expect("valid timing");
    while let Some(ev) = demux.poll_event() {
        if let DemuxEvent::TrackAdded(spec) = ev
            && let CodecConfig::Eac3 { config, .. } = spec.config
        {
            return Some(config.substreams[0].bsmod);
        }
    }
    None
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

/// Liveness is kept: when no intact frame is held at all (every frame of a
/// very lossy capture damaged) the track is still announced from the first
/// header-valid frame rather than never, as in #1315.
#[test]
fn eac3_probe_with_no_intact_frame_still_announces_the_track() {
    use test_harness::ac3::{damaged_for_tests, eac3_bsi};
    let bad = damaged_for_tests(eac3_bsi(0, 0, 63, 2, false, 0, 3, None, Some(2)));
    let pes = [bad.clone(), bad].concat();
    assert_eq!(live_eac3_bsmod(&eac3_pes_ts(&[pes.clone(), pes])), Some(2));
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
    // A PES is only delivered when the next one starts, so `k` access units
    // reach the probe from `k + 1` PES; the first access unit holds two
    // frames and every later one a dependent, so `k` of them are `k + 1`
    // chained frames, i.e. as many frames as PES sent.
    let bound = EAC3_PROBE_MAX_FRAMES;
    assert_eq!(live_eac3_tracks(&build(bound - 1)), 0, "one frame short");
    assert_eq!(live_eac3_tracks(&build(bound)), 1, "bound reached");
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
    // A PES is only delivered when the next one starts: two PES, one payload.
    assert_eq!(
        live_eac3_tracks(&eac3_pes_ts(&[lossy.clone(), lossy])),
        1,
        "broken chain"
    );
    assert_eq!(
        live_eac3_tracks(&eac3_pes_ts(&[clean.clone(), clean])),
        0,
        "the access unit merely ends"
    );
}

/// `(source PID, track_id)` of every `TrackAdded`, in event order.
fn live_track_added_ids(ts: &[u8]) -> Vec<(u16, u32)> {
    let mut demux = StreamingTsDemux::new(test_limits());
    let mut out = Vec::new();
    for chunk in ts.chunks(TS_PACKET_SIZE * 16) {
        demux.feed(chunk).expect("valid timing");
        while let Some(ev) = demux.poll_event() {
            if let DemuxEvent::TrackAdded(spec) = ev {
                out.push((
                    spec.source_pid.map_or(0, |p| p.value()),
                    spec.track_id.value(),
                ));
            }
        }
    }
    out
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

/// PMT body (Table 2-33) with one ES entry per `(pid, stream_type)`, in order.
fn pmt_body_multi(es: &[(Pid, u8)]) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&(0xE000 | es[0].0.value()).to_be_bytes());
    body.extend_from_slice(&0xF000u16.to_be_bytes());
    for &(pid, stream_type) in es {
        body.push(stream_type);
        body.extend_from_slice(&(0xE000 | pid.value()).to_be_bytes());
        body.extend_from_slice(&0xF000u16.to_be_bytes());
    }
    body
}

/// What a live feed reported, in order.
#[derive(Debug, PartialEq, Eq, Clone)]
enum Seen {
    Added(u16, u32),
    Resolved,
    Sample(u32),
    Removed(u32),
}

/// Feed `ts` live (never `finish()`) and record the events that matter.
fn seen_events(ts: &[u8]) -> Vec<Seen> {
    let mut demux = StreamingTsDemux::new(test_limits());
    let mut out = Vec::new();
    for chunk in ts.chunks(TS_PACKET_SIZE * 16) {
        demux.feed(chunk).expect("valid timing");
        while let Some(ev) = demux.poll_event() {
            match ev {
                DemuxEvent::TrackAdded(spec) => out.push(Seen::Added(
                    spec.source_pid.map_or(0, |p| p.value()),
                    spec.track_id.value(),
                )),
                DemuxEvent::TracksResolved { .. } => out.push(Seen::Resolved),
                DemuxEvent::Sample { track_id, .. } => out.push(Seen::Sample(track_id.value())),
                DemuxEvent::TrackRemoved { track_id, .. } => {
                    out.push(Seen::Removed(track_id.value()));
                }
                _ => {}
            }
        }
    }
    out
}

fn added(seen: &[Seen]) -> Vec<(u16, u32)> {
    seen.iter()
        .filter_map(|e| match e {
            Seen::Added(p, t) => Some((*p, *t)),
            _ => None,
        })
        .collect()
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

/// A TS with a PMT-first head `(0x100, head_type)` sending `head_pes`
/// (stamped PES, after `flood_packets` TS packets of `flood` traffic) and a
/// healthy flood PID `(0x101, flood_type)` sending `flood_payload(n)` as
/// one PES each.
fn silent_head_ts(
    head_type: u8,
    head_pes: &[Vec<u8>],
    flood_type: u8,
    flood_payload: impl Fn(usize) -> Vec<u8>,
    flood_packets: usize,
) -> Vec<u8> {
    let head = Pid::from_const(0x0100);
    let flood = Pid::from_const(0x0101);
    let mut ts = psi_section_packets(PAT_PID_UNDER_TEST, 0, 0x00, &pat_body());
    ts.extend(psi_section_packets(
        PMT_PID_UNDER_TEST,
        0,
        0x02,
        &pmt_body_multi(&[(head, head_type), (flood, flood_type)]),
    ));
    let mut cc = [0u8; 2];
    let mut push = |ts: &mut Vec<u8>, which: usize, pes: &[u8]| {
        let pid = if which == 0 { head } else { flood };
        let packets = pes_packets(pid, cc[which], pes);
        cc[which] = cc[which].wrapping_add((packets.len() / TS_PACKET_SIZE) as u8);
        ts.extend_from_slice(&packets);
    };
    let start = ts.len();
    let mut n = 0usize;
    while (ts.len() - start) / TS_PACKET_SIZE < flood_packets {
        let pes = pes_packet(
            ES_STREAM_ID_MPEG_AUDIO,
            CARRY_BASE_PTS_90K + n as i64 * 1920,
            None,
            &flood_payload(n),
        );
        push(&mut ts, 1, &pes);
        n += 1;
    }
    for (i, h) in head_pes.iter().enumerate() {
        let pes = pes_packet(
            ES_STREAM_ID_MPEG_AUDIO,
            CARRY_BASE_PTS_90K + i as i64 * 2160,
            None,
            h,
        );
        push(&mut ts, 0, &pes);
    }
    // Two more flood PES so the last head/flood PES is delivered.
    for k in 0..2 {
        let pes = pes_packet(
            ES_STREAM_ID_MPEG_AUDIO,
            CARRY_BASE_PTS_90K + (n + k) as i64 * 1920,
            None,
            &flood_payload(n + k),
        );
        push(&mut ts, 1, &pes);
    }
    ts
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

/// Feed `ts` one TS packet at a time; return the packet index at which the
/// first `TrackAdded` appeared and the backlog bytes PID 0x0101 held just
/// before that packet.
fn first_announce(ts: &[u8]) -> Option<(usize, usize)> {
    let mut demux = StreamingTsDemux::new(test_limits());
    let mut prev = 0usize;
    for (i, chunk) in ts.chunks(TS_PACKET_SIZE).enumerate() {
        demux.feed(chunk).expect("valid timing");
        while let Some(ev) = demux.poll_event() {
            if matches!(ev, DemuxEvent::TrackAdded(_)) {
                return Some((i, prev));
            }
        }
        prev = demux
            .streams
            .get(&Pid::from_const(0x0101))
            .map_or(0, |s| s.backlog_bytes);
    }
    None
}

/// Enough flood packets (one-frame ADTS PES, ~100 ES bytes per TS packet) to
/// park well over `SILENT_HEAD_PARKED_BYTES`, but under the 4 MiB cap.
const FLOOD_PAST_CRITERION: usize = 25_000;

/// Flood packets past the old 8192-packet bound that still park less than
/// `SILENT_HEAD_PARKED_BYTES`, each costing its bytes plus its entry.
const FLOOD_BELOW_CRITERION: usize = 9_000;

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

