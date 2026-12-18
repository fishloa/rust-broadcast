//! Issue #5022: after a video stall the PCR-only fill packets must sit where
//! their PCR value says they do in the byte stream (ISO/IEC 13818-1 §2.4.2.2,
//! `private/specs-verified/mpeg/mpeg-ts/tables/h222_0/pcr.md`): each fill is
//! emitted before any packet later in time is released, so the byte gap
//! between two PCR anchors follows the transport rate and `PcrTimeline`
//! (`mpeg_ts::pcr::PcrTimeline`) sees no jump larger than one PCR interval.
//!
//! `fixtures/ts/h264-aac.ts` is stalled for 20 video frames with audio
//! continuing. The push path (`multimux`'s `TsPushMux`) flushes the muxer after
//! every sample, which is the case the fill ordering broke: a flush releases
//! everything the stage holds, so a fill that is only computed when the next
//! video sample arrives lands after the audio already written.
#![cfg(feature = "std")]

use core::time::Duration;

use broadcast_common::clock33::pcr_forward_distance;
use broadcast_core::stage::{Instant, Stage};
use mpeg_ts::TsPacket;
use mpeg_ts::pcr::PcrTimeline;
use transmux::mux_stage::{MuxInput, MuxOutput};
use transmux::{DEFAULT_PSI_INTERVAL, Sample, TsMuxStage};

/// One 188-byte TS packet.
const PKT: usize = 188;
/// 90 kHz ticks per 27 MHz tick (ISO/IEC 13818-1 §2.4.3.5).
const TICKS_27MHZ_PER_90KHZ: u64 = 300;
/// Offset within a packet of the byte whose last bit ends `program_clock_reference_base`.
const PCR_BASE_LAST_BYTE: u64 = mpeg_ts::pcr::PCR_BASE_LAST_BYTE;
/// First video frame dropped in the stall.
const STALL_FROM: usize = 30;
/// Number of video frames the stall lasts.
const STALL_FRAMES: usize = 20;
/// One PCR interval of TR 101 290 indicator 2.3 (40 ms), in 90 kHz ticks.
const PCR_INTERVAL_TICKS: i128 = 3_600;
/// `PcrTimeline`'s largest unflagged forward step (TR 101 290 indicator 2.3b).
const MAX_STEP: Duration = Duration::from_millis(100);
/// Allowed deviation of a PCR pair from the stream's own byte rate.
const RATE_TOLERANCE_PERCENT: f64 = 10.0;
/// A PCR anchor found in the transport stream.
struct Anchor {
    /// Index of the 188-byte packet carrying the PCR.
    packet: usize,
    /// PID the PCR was carried on.
    pid: u16,
    /// The PCR on the 27 MHz clock.
    ticks: u64,
}

/// Every PCR anchor in `stream`, in stream order.
fn anchors(stream: &[u8]) -> Vec<Anchor> {
    let mut out = Vec::new();
    for (index, raw) in stream.chunks_exact(PKT).enumerate() {
        let Ok(packet) = TsPacket::parse(raw) else {
            continue;
        };
        let Some(Ok(field)) = packet.adaptation_field() else {
            continue;
        };
        if let Some(pcr) = field.pcr
            && let Ok(clock) = pcr.to_clock27()
        {
            out.push(Anchor {
                packet: index,
                pid: packet.header.pid.value(),
                ticks: clock.ticks(),
            });
        }
    }
    out
}

/// Whether the packet at `index` carries a payload (`adaptation_field_control`
/// `01` or `11`, ISO/IEC 13818-1 Table 2-5).
fn has_payload(stream: &[u8], index: usize) -> bool {
    let control = (stream[index * PKT + 3] >> 4) & 0x03;
    control == 0x01 || control == 0x03
}

/// The stalled fixture's samples in decode order: video frames
/// `STALL_FROM..STALL_FROM + STALL_FRAMES` dropped, audio untouched.
fn stalled_decode_order() -> Vec<(transmux::TrackSpec, Sample)> {
    let ts = test_fixtures::read("ts/h264-aac.ts");
    let media = test_harness::collect::media_from_ts(&ts).expect("demux h264-aac.ts");
    let mut items: Vec<(i128, transmux::TrackSpec, Sample)> = Vec::new();
    for track in &media.tracks {
        let mut video_seen = 0usize;
        for sample in &track.samples {
            if track.spec.config.is_video() {
                let dropped = (STALL_FROM..STALL_FROM + STALL_FRAMES).contains(&video_seen);
                video_seen += 1;
                if dropped {
                    continue;
                }
            }
            let dts = i128::from(sample.timing.and_then(|t| t.dts()).unwrap_or(0));
            let key = dts * 90_000 / i128::from(track.spec.timescale.get());
            items.push((key, track.spec.clone(), sample.clone()));
        }
    }
    items.sort_by_key(|(key, _, _)| *key);
    items
        .into_iter()
        .map(|(_, spec, sample)| (spec, sample))
        .collect()
}

/// Mux the stalled fixture through a fresh [`TsMuxStage`], flushing the stage
/// after every sample when `flush_each` is set (the push path's `flush_mux`).
fn mux_stalled(flush_each: bool) -> Vec<u8> {
    let feed = stalled_decode_order();
    let mut stage = TsMuxStage::new(
        Some(DEFAULT_PSI_INTERVAL),
        u64::MAX,
        test_harness::limits::ts_max_pcr_fill(),
    );
    let mut announced: Vec<transmux::TrackSpec> = Vec::new();
    for (spec, _) in &feed {
        if !announced.iter().any(|held| held.track_id == spec.track_id) {
            announced.push(spec.clone());
            Stage::feed(
                &mut stage,
                MuxInput::Track(Box::new(spec.clone())),
                Instant::ZERO,
            )
            .expect("announce track");
        }
    }
    let mut out = Vec::new();
    for (spec, sample) in feed {
        Stage::feed(
            &mut stage,
            MuxInput::Sample {
                track: spec.track_id,
                sample,
            },
            Instant::ZERO,
        )
        .expect("feed sample");
        if flush_each {
            Stage::feed(&mut stage, MuxInput::Flush, Instant::ZERO).expect("flush");
        }
        while let Some(output) = Stage::poll(&mut stage) {
            if let MuxOutput::Bytes(chunk) = output {
                out.extend_from_slice(&chunk);
            }
        }
    }
    Stage::finish(&mut stage).expect("finish");
    while let Some(output) = Stage::poll(&mut stage) {
        if let MuxOutput::Bytes(chunk) = output {
            out.extend_from_slice(&chunk);
        }
    }
    out
}

/// Every consecutive PCR pair's byte gap over its PCR delta stays within the
/// stream's rate ±[`RATE_TOLERANCE_PERCENT`] %. A pair with no payload between
/// its two packets must still be the stream's rate apart: fills bunched back
/// to back are one packet apart for a 40 ms PCR step.
fn assert_pcr_pairs_follow_the_stream_rate(stream: &[u8]) {
    let all = anchors(stream);
    let pcr_pid = all.first().expect("the stream carries PCRs").pid;
    let pcrs: Vec<&Anchor> = all.iter().filter(|a| a.pid == pcr_pid).collect();
    assert!(pcrs.len() > 2, "the stalled stream carries PCRs");
    let span_rate = |from: &Anchor, to: &Anchor| -> f64 {
        let bytes = (to.packet - from.packet) as f64 * PKT as f64;
        let ticks = (pcr_forward_distance(from.ticks, to.ticks) / TICKS_27MHZ_PER_90KHZ) as f64;
        bytes / ticks
    };
    let stream_rate = span_rate(
        pcrs.first().expect("a first PCR"),
        pcrs.last().expect("a last PCR"),
    );
    for (index, pair) in pcrs.windows(2).enumerate() {
        let bare = !(pair[0].packet + 1..pair[1].packet).any(|at| has_payload(stream, at));
        if !bare {
            continue;
        }
        let rate = span_rate(pair[0], pair[1]);
        let deviation = (rate - stream_rate).abs() / stream_rate * 100.0;
        assert!(
            deviation <= RATE_TOLERANCE_PERCENT,
            "PCR pair {index} (packets {}..{}): {rate:.3} bytes/tick over a {} ms PCR step, \
             {deviation:.1}% off the stream's {stream_rate:.3} bytes/tick: the PCRs are bunched \
             with no payload between them",
            pair[0].packet,
            pair[1].packet,
            pcr_forward_distance(pair[0].ticks, pair[1].ticks) / TICKS_27MHZ_PER_90KHZ / 90,
        );
    }
}

/// A `PcrTimeline` over `stream` stays monotone and steps no more than one PCR
/// interval between consecutive PCR anchors, with no re-anchor event.
fn assert_timeline_stays_monotone_per_interval(stream: &[u8]) {
    let all = anchors(stream);
    let pcr_pid = all.first().expect("the stream carries PCRs").pid;
    let pid = mpeg_ts::pid::Pid::try_new(pcr_pid).expect("a valid PCR PID");
    let mut timeline = PcrTimeline::new(pid, MAX_STEP);
    let mut events = Vec::new();
    timeline.push(stream, |event| events.push(event));
    assert!(events.is_empty(), "no re-anchor events: {events:?}");
    let pcrs: Vec<&Anchor> = all.iter().filter(|a| a.pid == pcr_pid).collect();
    let mut previous: Option<(i128, usize)> = None;
    for anchor in &pcrs {
        let pos = anchor.packet as u64 * PKT as u64 + PCR_BASE_LAST_BYTE;
        let time = timeline
            .time_at(pos)
            .expect("a PCR anchor's own byte has a time");
        if let Some((previous, previous_packet)) = previous {
            let step = time - previous;
            assert!(
                step >= 0,
                "the timeline steps backwards at packet {}: {step} ticks",
                anchor.packet
            );
            assert!(
                step <= PCR_INTERVAL_TICKS * i128::from(TICKS_27MHZ_PER_90KHZ),
                "PCR anchors at packets {previous_packet}..{} are {} ms apart on the timeline \
                 (more than one PCR interval)",
                anchor.packet,
                step / i128::from(TICKS_27MHZ_PER_90KHZ) / 90,
            );
        }
        previous = Some((time, anchor.packet));
    }
}

#[test]
fn pcr_fills_after_a_video_stall_keep_the_byte_rate_in_the_push_path() {
    let stream = mux_stalled(true);
    assert_pcr_pairs_follow_the_stream_rate(&stream);
    assert_timeline_stays_monotone_per_interval(&stream);
}

#[test]
fn pcr_fills_after_a_video_stall_keep_the_byte_rate_in_the_plain_path() {
    let stream = mux_stalled(false);
    assert_pcr_pairs_follow_the_stream_rate(&stream);
    assert_timeline_stays_monotone_per_interval(&stream);
}
