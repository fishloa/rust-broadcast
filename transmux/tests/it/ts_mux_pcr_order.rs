//! Issue #5022 follow-up: `TsMuxStage` takes its input in decode order
//! (`InterleaveStage` in front of it, see the stage's docs), and a PCR-carrying
//! sample whose PCR would land below the last PCR already emitted is never
//! written silently: it carries `discontinuity_indicator` (ISO/IEC 13818-1
//! §2.4.3.5, `private/specs-verified/mpeg/mpeg-ts/tables/h222_0/pcr.md`) and
//! the muxer reports a typed `Damage`.
//!
//! The `max_pcr_fill` cap bounds the PCR-only fills the stream-time fill path
//! emits while the PCR track is idle: a companion track jumping forward by
//! more than the cap gets fills only up to the cap, then the PCR sample after
//! the gap is flagged discontinuous and reported.
#![cfg(feature = "std")]

use core::time::Duration;

use broadcast_common::clock33::pcr_signed_distance;
use broadcast_core::damage::DamageKind;
use broadcast_core::ids::TrackId;
use broadcast_core::stage::{Instant, Stage};
use mpeg_ts::TsPacket;
use transmux::mux_stage::{MuxInput, MuxOutput};
use transmux::{Sample, TrackSpec, TsMuxStage};

use crate::hub_fixtures;

/// One 188-byte TS packet.
const PKT: usize = 188;
/// 90 kHz ticks in one 40 ms PCR interval.
const INTERVAL: u64 = 3_600;
/// The same interval as a sample duration.
const FRAME_TICKS: u32 = 3_600;
/// 90 kHz ticks per millisecond.
const TICKS_PER_MS_90K: i64 = 90;
/// 48 kHz ticks per millisecond (the dummy audio track's timescale).
const TICKS_PER_MS_48K: i64 = 48;
/// 27 MHz ticks per 90 kHz tick (ISO/IEC 13818-1 §2.4.3.5).
const TICKS_27MHZ_PER_90KHZ: u64 = 300;
/// `max_pcr_fill` used by the cap test.
const CAP: Duration = Duration::from_secs(1);
/// 90 kHz ticks in [`CAP`].
const CAP_TICKS: u64 = 90_000;
/// Forward jump of the idle PCR track's companion, in milliseconds.
const IDLE_JUMP_MS: i64 = 60_000;
/// Video frame period in milliseconds.
const FRAME_MS: i64 = 40;
/// Audio sample period in milliseconds.
const AUDIO_MS: i64 = 10;
/// Number of video frames in the out-of-order scenario.
const FRAMES: i64 = 6;

/// A PCR anchor: the PID, the PCR on the 27 MHz clock and whether the packet
/// sets `discontinuity_indicator`.
struct Anchor {
    pid: u16,
    ticks: u64,
    discontinuity: bool,
}

/// Every PCR anchor in `stream`, in stream order.
fn anchors(stream: &[u8]) -> Vec<Anchor> {
    let mut out = Vec::new();
    for raw in stream.chunks_exact(PKT) {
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
                pid: packet.header.pid.value(),
                ticks: clock.ticks(),
                discontinuity: field.discontinuity_indicator,
            });
        }
    }
    out
}

/// One dummy video sample at `dts` 90 kHz ticks: one length-prefixed NAL.
fn video_sample(dts: i64) -> Sample {
    Sample::new(
        vec![0, 0, 0, 2, 0x65, 0xAA],
        Some(dts),
        Some(dts),
        Some(FRAME_TICKS),
        true,
    )
    .expect("valid timing")
}

/// One 1024-tick dummy audio sample at `dts` 48 kHz ticks.
fn audio_sample(dts: i64) -> Sample {
    Sample::new(
        vec![0x21u8, 0x10, 0x04, 0x60, 0x8C, 0x1C],
        Some(dts),
        Some(dts),
        Some(1_024),
        true,
    )
    .expect("valid timing")
}

/// Feed one input and collect the bytes it released.
fn feed_and_drain(stage: &mut TsMuxStage, input: MuxInput, out: &mut Vec<u8>) {
    Stage::feed(stage, input, Instant::ZERO).expect("feed");
    drain(stage, out);
}

/// Collect every byte output the stage has queued.
fn drain(stage: &mut TsMuxStage, out: &mut Vec<u8>) {
    while let Some(output) = Stage::poll(stage) {
        if let MuxOutput::Bytes(chunk) = output {
            out.extend_from_slice(&chunk);
        }
    }
}

/// A fresh two-track stage: dummy AVC video on the PCR PID, dummy AAC audio.
fn stage_with(limit: Duration) -> (TsMuxStage, TrackSpec, TrackSpec) {
    let video = hub_fixtures::video_track();
    let audio = hub_fixtures::audio_track();
    let mut stage = TsMuxStage::new(None, u64::MAX, limit);
    let mut out = Vec::new();
    feed_and_drain(
        &mut stage,
        MuxInput::Track(Box::new(video.clone())),
        &mut out,
    );
    feed_and_drain(
        &mut stage,
        MuxInput::Track(Box::new(audio.clone())),
        &mut out,
    );
    (stage, video, audio)
}

/// The stream's PCR PID and every PCR anchor on it, in stream order.
fn pcr_anchors(stream: &[u8]) -> (u16, Vec<Anchor>) {
    let all = anchors(stream);
    let pid = all.first().expect("the stream carries PCRs").pid;
    let pcrs = all.into_iter().filter(|a| a.pid == pid).collect();
    (pid, pcrs)
}

/// `(backward steps, silent backward steps)` among the consecutive PCR anchors
/// on the stream's PCR PID: a backward step is silent unless the packet
/// carrying the later PCR sets `discontinuity_indicator`.
fn backward_steps(stream: &[u8]) -> (usize, usize) {
    let (_, pcrs) = pcr_anchors(stream);
    let mut backward = 0usize;
    let mut silent = 0usize;
    for pair in pcrs.windows(2) {
        let step = pcr_signed_distance(pair[0].ticks, pair[1].ticks);
        if step < 0 {
            backward += 1;
            if !pair[1].discontinuity {
                silent += 1;
            }
        }
    }
    (backward, silent)
}

/// Audio fed 100 ms and 300 ms ahead of video, straight into `TsMuxStage`
/// without an interleave: the fills overshoot the video frame's own time and
/// the frame's PCR lands below them. Every backward step is flagged and
/// reported as `Damage`; none is written silently.
#[test]
fn a_backward_pcr_from_audio_ahead_is_flagged_and_reported() {
    for ahead_ms in [100, 300] {
        let (mut stage, video, audio) = stage_with(Duration::from_secs(10));
        let mut out = Vec::new();
        let mut audio_ms = 0i64;
        for frame in 0..FRAMES {
            let frame_ms = frame * FRAME_MS;
            while audio_ms <= frame_ms + ahead_ms {
                feed_and_drain(
                    &mut stage,
                    MuxInput::Sample {
                        track: audio.track_id,
                        sample: audio_sample(audio_ms * TICKS_PER_MS_48K),
                    },
                    &mut out,
                );
                audio_ms += AUDIO_MS;
            }
            feed_and_drain(
                &mut stage,
                MuxInput::Sample {
                    track: video.track_id,
                    sample: video_sample(frame_ms * TICKS_PER_MS_90K),
                },
                &mut out,
            );
        }
        Stage::finish(&mut stage).expect("finish");
        drain(&mut stage, &mut out);
        let (backward, silent) = backward_steps(&out);
        assert!(
            backward > 0,
            "audio {ahead_ms} ms ahead of video produces backward PCR steps"
        );
        assert_eq!(
            silent, 0,
            "audio {ahead_ms} ms ahead: every backward PCR step is flagged"
        );
        let mut damage = Vec::new();
        while let Some(report) = stage.take_damage() {
            damage.push((report.kind(), report.what(), report.location().track()));
        }
        assert!(
            damage.contains(&(
                DamageKind::TimelineRepaired,
                BACKWARD_PCR_DAMAGE,
                Some(video.track_id)
            )),
            "audio {ahead_ms} ms ahead: the backward PCR is reported as Damage: {damage:?}"
        );
    }
}

/// The Damage `what` of a PCR that went backwards.
const BACKWARD_PCR_DAMAGE: &str = "PCR below the last PCR emitted; marked discontinuous";

/// The `max_pcr_fill` cap bounds the fills the stream-time fill path emits
/// while the PCR track is idle: a companion track jumping [`IDLE_JUMP_MS`]
/// ahead gets fills only up to the cap, and the PCR sample after the gap is
/// flagged discontinuous and reported.
#[test]
fn pcr_fills_stop_at_the_max_fill_cap_then_the_gap_is_flagged() {
    let (mut stage, video, audio) = stage_with(CAP);
    let mut out = Vec::new();
    feed_and_drain(
        &mut stage,
        MuxInput::Sample {
            track: video.track_id,
            sample: video_sample(0),
        },
        &mut out,
    );
    let before_jump = out.len();
    feed_and_drain(
        &mut stage,
        MuxInput::Sample {
            track: audio.track_id,
            sample: audio_sample(TICKS_PER_MS_48K),
        },
        &mut out,
    );
    feed_and_drain(
        &mut stage,
        MuxInput::Sample {
            track: audio.track_id,
            sample: audio_sample(IDLE_JUMP_MS * TICKS_PER_MS_48K),
        },
        &mut out,
    );
    let after_jump = out.len();
    feed_and_drain(
        &mut stage,
        MuxInput::Sample {
            track: video.track_id,
            sample: video_sample(IDLE_JUMP_MS * TICKS_PER_MS_90K),
        },
        &mut out,
    );
    Stage::finish(&mut stage).expect("finish");
    drain(&mut stage, &mut out);

    let (pcr_pid, _) = pcr_anchors(&out);
    let fills_during_jump: Vec<u64> = anchors(&out[before_jump..after_jump])
        .into_iter()
        .filter(|a| a.pid == pcr_pid)
        .map(|a| a.ticks / TICKS_27MHZ_PER_90KHZ)
        .collect();
    let expected_fills = CAP_TICKS / INTERVAL - 1;
    assert_eq!(
        fills_during_jump,
        (1..=expected_fills)
            .map(|n| n * INTERVAL)
            .collect::<Vec<_>>(),
        "fills stop at the cap: one per interval up to just under max_pcr_fill"
    );
    let jump = anchors(&out[after_jump..])
        .into_iter()
        .find(|a| a.pid == pcr_pid)
        .expect("the PCR sample after the gap");
    assert_eq!(
        jump.ticks / TICKS_27MHZ_PER_90KHZ,
        u64::try_from(IDLE_JUMP_MS * TICKS_PER_MS_90K).expect("fits"),
        "the next PCR is the sample after the gap"
    );
    assert!(
        jump.discontinuity,
        "the PCR sample after the capped gap carries discontinuity_indicator"
    );
    let damages: Vec<(DamageKind, Option<TrackId>)> = {
        let mut v = Vec::new();
        while let Some(d) = stage.take_damage() {
            v.push((d.kind(), d.location().track()));
        }
        v
    };
    assert!(
        damages.contains(&(DamageKind::LimitReached, Some(video.track_id))),
        "the unfilled gap is reported as Damage: {damages:?}"
    );
}

/// A backward PCR and a gap past `max_pcr_fill` in one report window are two
/// reports: neither overwrites the other.
#[test]
fn a_backward_pcr_and_a_gap_are_both_reported() {
    const AHEAD_MS: i64 = 300;
    let (mut stage, video, audio) = stage_with(CAP);
    let mut out = Vec::new();
    let mut feed = |stage: &mut TsMuxStage, track: TrackId, sample: Sample| {
        feed_and_drain(stage, MuxInput::Sample { track, sample }, &mut out);
    };
    feed(&mut stage, video.track_id, video_sample(0));
    feed(
        &mut stage,
        audio.track_id,
        audio_sample(AHEAD_MS * TICKS_PER_MS_48K),
    );
    feed(
        &mut stage,
        video.track_id,
        video_sample(FRAME_MS * TICKS_PER_MS_90K),
    );
    feed(
        &mut stage,
        audio.track_id,
        audio_sample(IDLE_JUMP_MS * TICKS_PER_MS_48K),
    );
    feed(
        &mut stage,
        video.track_id,
        video_sample(IDLE_JUMP_MS * TICKS_PER_MS_90K),
    );
    let mut kinds = Vec::new();
    while let Some(report) = stage.take_damage() {
        kinds.push(report.kind());
    }
    assert!(
        kinds.contains(&DamageKind::TimelineRepaired),
        "the backward PCR is reported: {kinds:?}"
    );
    assert!(
        kinds.contains(&DamageKind::LimitReached),
        "the gap is reported: {kinds:?}"
    );
}

/// Video frames per lap of the restart scenario.
const LAP_FRAMES: i64 = 25;

/// A `Discontinuity` before a lap that restarts the timestamps is a new time
/// base, not a backward PCR or a PCR gap: nothing is reported as damage, and
/// no PCR after the break belongs to the old timeline.
#[test]
fn a_restart_after_a_discontinuity_is_not_damage() {
    let (mut stage, video, audio) = stage_with(CAP);
    let mut out = Vec::new();
    let lap = |stage: &mut TsMuxStage, out: &mut Vec<u8>| {
        for frame in 0..LAP_FRAMES {
            let frame_ms = frame * FRAME_MS;
            feed_and_drain(
                stage,
                MuxInput::Sample {
                    track: video.track_id,
                    sample: video_sample(frame_ms * TICKS_PER_MS_90K),
                },
                out,
            );
            feed_and_drain(
                stage,
                MuxInput::Sample {
                    track: audio.track_id,
                    sample: audio_sample(frame_ms * TICKS_PER_MS_48K),
                },
                out,
            );
        }
    };
    lap(&mut stage, &mut out);
    feed_and_drain(
        &mut stage,
        MuxInput::Discontinuity { track: None },
        &mut out,
    );
    let first_lap = out.len();
    lap(&mut stage, &mut out);
    Stage::finish(&mut stage).expect("finish");
    drain(&mut stage, &mut out);
    let mut damage = Vec::new();
    while let Some(report) = stage.take_damage() {
        damage.push(report.what());
    }
    assert!(
        damage.is_empty(),
        "a signalled restart is not damage: {damage:?}"
    );
    let (_, after) = pcr_anchors(&out[first_lap..]);
    assert!(
        after.first().is_some_and(|anchor| anchor.discontinuity),
        "the first PCR after the break is the new time base's, flagged"
    );
    assert!(
        after
            .windows(2)
            .all(|pair| pcr_signed_distance(pair[0].ticks, pair[1].ticks) > 0),
        "no PCR after the break steps back to the old timeline"
    );
}
