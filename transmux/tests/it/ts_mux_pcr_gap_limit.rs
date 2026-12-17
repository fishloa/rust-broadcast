//! The PCR-only fill between two PCR stamps is bounded by the caller's
//! `max_pcr_fill`: a forward decode-time jump past it is not filled, the next
//! PCR carries `discontinuity_indicator` (ISO/IEC 13818-1 §2.4.3.5, held at
//! `private/specs-verified/`) and the break is reported as damage.
#![cfg(feature = "std")]

use std::time::Duration;

use broadcast_core::damage::DamageKind;
use broadcast_core::ids::TrackId;
use broadcast_core::stage::{Instant, Stage};
use test_harness::values::timescale;
use transmux::mux_stage::{MuxInput, MuxOutput};
use transmux::pipeline::CodecConfig;
use transmux::{DEFAULT_PSI_INTERVAL, Sample, TsMuxStage};

use crate::hub_fixtures;

const PKT: usize = 188;
const PAT_PID: u16 = 0x0000;
const PMT_PID: u16 = 0x1000;
const FILL_LIMIT: Duration = Duration::from_secs(1);
const FILL_INTERVAL_TICKS: u64 = 3_600;
const CLOCK_HZ: u64 = 90_000;
const HUGE_JUMP_SECONDS: i64 = 1 << 36;
const PSI_AND_SAMPLE_PACKETS: usize = 16;
const AF_FLAGS_OFFSET: usize = 5;
const DISCONTINUITY_FLAG: u8 = 0x80;
const PCR_FLAG: u8 = 0x10;
const CC_MASK: u8 = 0x0F;

fn fill_bound_packets() -> usize {
    (FILL_LIMIT.as_secs() * CLOCK_HZ / FILL_INTERVAL_TICKS) as usize + PSI_AND_SAMPLE_PACKETS
}

fn video_config() -> CodecConfig {
    hub_fixtures::video_track().config
}

fn sample_at(dts: i64) -> Sample {
    Sample::new(
        vec![0, 0, 0, 4, 0x65, 0xAA, 0xAA, 0xAA],
        Some(dts),
        Some(dts),
        Some(1),
        true,
    )
    .expect("valid timing")
}

fn mux(limit: Duration, jump_seconds: i64) -> (Vec<u8>, Option<broadcast_core::damage::Damage>) {
    let spec = transmux::TrackSpec::new(TrackId::new(1), timescale(1), video_config());
    let mut stage = TsMuxStage::new(Some(DEFAULT_PSI_INTERVAL), u64::MAX, limit);
    let mut bytes = Vec::new();
    let mut inputs = vec![
        MuxInput::Track(Box::new(spec)),
        MuxInput::Sample {
            track: TrackId::new(1),
            sample: sample_at(0),
        },
        MuxInput::Sample {
            track: TrackId::new(1),
            sample: sample_at(jump_seconds),
        },
    ];
    for input in inputs.drain(..) {
        Stage::feed(&mut stage, input, Instant::ZERO).expect("feed");
    }
    Stage::finish(&mut stage).expect("finish");
    while let Some(output) = Stage::poll(&mut stage) {
        if let MuxOutput::Bytes(chunk) = output {
            bytes.extend_from_slice(&chunk);
        }
    }
    (bytes, stage.take_damage())
}

fn video_packets(bytes: &[u8]) -> Vec<&[u8]> {
    bytes
        .chunks_exact(PKT)
        .filter(|p| {
            let pid = u16::from(p[1] & 0x1F) << 8 | u16::from(p[2]);
            pid != PAT_PID && pid != PMT_PID
        })
        .collect()
}

fn has_flag(packet: &[u8], flag: u8) -> bool {
    packet[3] & 0x20 != 0 && packet[4] > 0 && packet[AF_FLAGS_OFFSET] & flag != 0
}

fn is_payload_free(packet: &[u8]) -> bool {
    packet[3] & 0x10 == 0
}

#[test]
fn a_jump_past_the_limit_is_not_filled_and_is_marked_and_reported() {
    let (bytes, damage) = mux(FILL_LIMIT, HUGE_JUMP_SECONDS);
    assert!(
        bytes.len() <= fill_bound_packets() * PKT,
        "output stays within the limit: {} bytes",
        bytes.len()
    );
    let video = video_packets(&bytes);
    let pcrs: Vec<&&[u8]> = video.iter().filter(|p| has_flag(p, PCR_FLAG)).collect();
    assert_eq!(pcrs.len(), 2, "the two samples' PCRs only");
    assert!(!has_flag(pcrs[0], DISCONTINUITY_FLAG));
    assert!(has_flag(pcrs[1], DISCONTINUITY_FLAG));
    assert!(video.iter().all(|p| !is_payload_free(p)), "nothing filled");
    let counters: Vec<u8> = video.iter().map(|p| p[3] & CC_MASK).collect();
    assert_eq!(
        counters,
        vec![0, 1],
        "the counters continue across the seam"
    );
    let damage = damage.expect("the unfilled gap is reported");
    assert_eq!(damage.kind(), DamageKind::LimitReached);
    assert_eq!(damage.location().track(), Some(TrackId::new(1)));
    assert_eq!(damage.location().ordinal(), Some(1));
}

#[test]
fn a_gap_within_the_limit_is_filled_as_before() {
    let jump = FILL_LIMIT.as_secs() as i64;
    let (bytes, damage) = mux(FILL_LIMIT, jump);
    assert_eq!(damage, None);
    let video = video_packets(&bytes);
    let fills = video.iter().filter(|p| is_payload_free(p)).count();
    assert_eq!(fills as u64, CLOCK_HZ / FILL_INTERVAL_TICKS - 1);
    assert!(video.iter().all(|p| !has_flag(p, DISCONTINUITY_FLAG)));
    let (unbounded, _) = mux(Duration::from_secs(3_600), jump);
    assert_eq!(bytes, unbounded, "a larger limit changes nothing here");
}

const SEGMENT_DURATION_TICKS: u32 = u32::MAX;
const SEGMENT_TIMESCALE: u32 = 1_000;
const SEGMENT_TARGET_SECS: u32 = 2;
const SEGMENT_FILL_LIMIT: Duration = Duration::from_secs(10);

#[test]
fn a_ts_hls_segment_with_one_huge_sample_duration_stays_bounded_and_reports() {
    let spec = transmux::TrackSpec::new(
        TrackId::new(1),
        timescale(SEGMENT_TIMESCALE),
        video_config(),
    );
    let mut seg = transmux::StreamingTsHlsSegmenter::new(
        vec![spec],
        core::time::Duration::from_secs(u64::from(SEGMENT_TARGET_SECS)),
        usize::MAX,
        test_harness::pending_limits(),
        transmux::TsHlsTimings::for_profile(broadcast_core::Profile::Headend)
            .with_max_pcr_fill(SEGMENT_FILL_LIMIT)
            .with_catch_up_hold(test_harness::limits::ts_hls_timings().catch_up_hold),
    )
    .expect("segmenter");
    let long = Sample::new(
        vec![0, 0, 0, 4, 0x65, 0xAA, 0xAA, 0xAA],
        Some(0),
        Some(0),
        Some(SEGMENT_DURATION_TICKS),
        true,
    )
    .expect("valid timing");
    let next = Sample::new(
        vec![0, 0, 0, 4, 0x41, 0xAA, 0xAA, 0xAA],
        Some(i64::from(SEGMENT_DURATION_TICKS)),
        Some(i64::from(SEGMENT_DURATION_TICKS)),
        Some(1),
        false,
    )
    .expect("valid timing");
    for sample in [long, next] {
        Stage::feed(
            &mut seg,
            MuxInput::Sample {
                track: TrackId::new(1),
                sample,
            },
            Instant::ZERO,
        )
        .expect("feed");
    }
    Stage::finish(&mut seg).expect("finish");
    let mut bytes = 0;
    while let Some(output) = Stage::poll(&mut seg) {
        if let MuxOutput::Segment(segment) = output {
            bytes += segment.bytes.len();
        }
    }
    let bound_packets = (SEGMENT_FILL_LIMIT.as_secs() * CLOCK_HZ / FILL_INTERVAL_TICKS) as usize
        + PSI_AND_SAMPLE_PACKETS;
    assert!(
        bytes <= bound_packets * PKT,
        "segment bytes stay within the limit: {bytes}"
    );
    let damage = seg.take_damage().expect("the unfilled gap is reported");
    assert_eq!(damage.kind(), DamageKind::LimitReached);
    assert_eq!(damage.location().ordinal(), Some(1));
}

const FRAME_COUNT: i64 = 40;
const FRAME_TIMESCALE: u32 = 90_000;
const FRAME_TICKS_25: i64 = 3_600;
const FRAME_TICKS_30: i64 = 3_000;
const SHORT_LIMIT: Duration = Duration::from_millis(20);
const LARGE_LIMIT: Duration = Duration::from_secs(3_600);

fn mux_frames(
    limit: Duration,
    frame_ticks: i64,
) -> (Vec<u8>, Option<broadcast_core::damage::Damage>) {
    let spec =
        transmux::TrackSpec::new(TrackId::new(1), timescale(FRAME_TIMESCALE), video_config());
    let mut stage = TsMuxStage::new(Some(DEFAULT_PSI_INTERVAL), u64::MAX, limit);
    Stage::feed(&mut stage, MuxInput::Track(Box::new(spec)), Instant::ZERO).expect("announce");
    for index in 0..FRAME_COUNT {
        Stage::feed(
            &mut stage,
            MuxInput::Sample {
                track: TrackId::new(1),
                sample: sample_at(index * frame_ticks),
            },
            Instant::ZERO,
        )
        .expect("feed");
    }
    Stage::finish(&mut stage).expect("finish");
    let mut bytes = Vec::new();
    while let Some(output) = Stage::poll(&mut stage) {
        if let MuxOutput::Bytes(chunk) = output {
            bytes.extend_from_slice(&chunk);
        }
    }
    (bytes, stage.take_damage())
}

#[test]
fn a_limit_under_the_pcr_interval_never_breaks_ordinary_video() {
    for frame_ticks in [FRAME_TICKS_25, FRAME_TICKS_30] {
        let (reference, reference_damage) = mux_frames(LARGE_LIMIT, frame_ticks);
        assert_eq!(reference_damage, None);
        for limit in [Duration::ZERO, SHORT_LIMIT] {
            let (bytes, damage) = mux_frames(limit, frame_ticks);
            assert_eq!(damage, None, "limit {limit:?}, frame {frame_ticks}");
            assert!(
                video_packets(&bytes)
                    .iter()
                    .all(|p| !has_flag(p, DISCONTINUITY_FLAG)),
                "no discontinuity_indicator at limit {limit:?}"
            );
            assert_eq!(bytes, reference, "limit {limit:?}, frame {frame_ticks}");
        }
    }
}

const TRUNCATED_ES_INFO: [u8; 3] = [0x0A, 0x09, 0x01];

#[test]
fn dropped_tails_and_a_pcr_gap_are_each_reported_once() {
    let mut stage = TsMuxStage::new(Some(DEFAULT_PSI_INTERVAL), u64::MAX, FILL_LIMIT);
    for id in [1, 2] {
        let mut spec = transmux::TrackSpec::new(TrackId::new(id), timescale(1), video_config());
        spec.es_info_descriptors = TRUNCATED_ES_INFO.to_vec();
        Stage::feed(&mut stage, MuxInput::Track(Box::new(spec)), Instant::ZERO).expect("track");
    }
    for dts in [0, HUGE_JUMP_SECONDS] {
        Stage::feed(
            &mut stage,
            MuxInput::Sample {
                track: TrackId::new(1),
                sample: sample_at(dts),
            },
            Instant::ZERO,
        )
        .expect("sample");
    }
    Stage::finish(&mut stage).expect("finish");
    let mut reports = Vec::new();
    while let Some(damage) = stage.take_damage() {
        reports.push((damage.kind(), damage.location().track()));
    }
    reports.sort_by_key(|(kind, track)| (format!("{kind:?}"), *track));
    assert_eq!(
        reports,
        vec![
            (DamageKind::LimitReached, Some(TrackId::new(1))),
            (DamageKind::MetadataSkipped, Some(TrackId::new(1))),
            (DamageKind::MetadataSkipped, Some(TrackId::new(2))),
        ]
    );
}

/// One video sample at `dts_ticks` (90 kHz) on the dummy video track: one
/// 2-byte length-prefixed NAL.
fn dummy_video_sample(dts_ticks: i64) -> Sample {
    Sample::new(
        vec![0, 0, 0, 2, 0x65, 0xAA],
        Some(dts_ticks),
        Some(dts_ticks),
        Some(120),
        true,
    )
    .expect("valid timing")
}

/// One 1024-tick AAC sample at `dts_ticks` (48 kHz) on the dummy audio track.
fn dummy_audio_sample(dts_ticks: i64) -> Sample {
    Sample::new(
        vec![0x21u8, 0x10, 0x04, 0x60, 0x8C, 0x1C],
        Some(dts_ticks),
        Some(dts_ticks),
        Some(1_024),
        true,
    )
    .expect("valid timing")
}

/// A `discontinuity_indicator` on the PCR PID marks a new time base
/// (ISO/IEC 13818-1 §2.4.3.5): the gap it opens takes no PCR-only fill of the
/// old time base, even while audio keeps the stream moving past the fill
/// times before the marked PCR sample arrives.
#[test]
fn a_discontinuity_mark_suspends_pcr_fills_into_its_gap() {
    let video = hub_fixtures::video_track();
    let audio = hub_fixtures::audio_track();
    let mut stage = TsMuxStage::new(None, u64::MAX, FILL_LIMIT);
    let feed = |stage: &mut TsMuxStage, input: MuxInput| {
        Stage::feed(stage, input, Instant::ZERO).expect("feed")
    };
    feed(&mut stage, MuxInput::Track(Box::new(video.clone())));
    feed(&mut stage, MuxInput::Track(Box::new(audio.clone())));
    let mut bytes = Vec::new();
    let drain = |stage: &mut TsMuxStage, bytes: &mut Vec<u8>| {
        while let Some(output) = Stage::poll(stage) {
            if let MuxOutput::Bytes(chunk) = output {
                bytes.extend_from_slice(&chunk);
            }
        }
    };
    feed(
        &mut stage,
        MuxInput::Sample {
            track: video.track_id,
            sample: dummy_video_sample(0),
        },
    );
    drain(&mut stage, &mut bytes);
    let before_mark = bytes.len();
    feed(
        &mut stage,
        MuxInput::Discontinuity {
            track: Some(video.track_id),
        },
    );
    // Audio at 10, 20, 45, 60 and 70 ms (48 kHz ticks): the keys past 40 ms
    // are past the first fill time of the gap, but the gap is a discontinuity
    // and takes no fill.
    for ms in [10, 20, 45, 60, 70] {
        feed(
            &mut stage,
            MuxInput::Sample {
                track: audio.track_id,
                sample: dummy_audio_sample(ms * 48),
            },
        );
        drain(&mut stage, &mut bytes);
    }
    let fillers = bytes[before_mark..]
        .chunks_exact(PKT)
        .filter(|p| is_payload_free(p))
        .count();
    assert_eq!(
        fillers, 0,
        "no PCR-only fill enters the gap a discontinuity mark opens"
    );
    feed(
        &mut stage,
        MuxInput::Sample {
            track: video.track_id,
            sample: dummy_video_sample(7_200),
        },
    );
    Stage::finish(&mut stage).expect("finish");
    drain(&mut stage, &mut bytes);
    let pcr_pid = stage.pcr_pid().expect("a PCR PID").value();
    let flagged: Vec<(u16, bool)> = bytes
        .chunks_exact(PKT)
        .filter(|p| has_flag(p, DISCONTINUITY_FLAG))
        .map(|p| {
            (
                u16::from(p[1] & 0x1F) << 8 | u16::from(p[2]),
                is_payload_free(p),
            )
        })
        .collect();
    assert_eq!(
        flagged,
        vec![(pcr_pid, false)],
        "only the marked PCR PID's next packet is flagged, and it is no fill"
    );
}
