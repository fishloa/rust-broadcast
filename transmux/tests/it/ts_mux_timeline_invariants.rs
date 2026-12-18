//! #5022: seeded multi-timeline streams through `TsMuxStage`. Every stream
//! of 2 to 6 timelines joined by full-stream `Discontinuity`s (forward and
//! backward jumps, one below the first origin, one of an hour or more,
//! back-to-back breaks, stalls, a PCR PID change, SCTE-35 cues) must come out
//! as a transport stream that keeps the continuity, PCR, PSI-repetition and
//! PTS invariants across every seam, with every unit delivered and nothing
//! reported as damage.
#![cfg(feature = "std")]

use std::time::Duration;

use broadcast_core::stage::{Instant, Stage};
use test_harness::ts_timeline::{
    PCR_TRACK_JUMPS_MS, Stream, Tracks, check, stream, stream_pcr_track_breaks,
    stream_pcr_track_jumps, stream_per_track, stream_two_changes,
};
use transmux::mux_stage::MuxOutput;
use transmux::{DEFAULT_PSI_INTERVAL, TsMuxStage};

/// Two disjoint seed ranges, 200 streams each.
const SEED_RANGES: [core::ops::Range<u64>; 2] = [0..200, 1_000_000..1_000_200];
/// The per-track-break variant's seed ranges: wider, since its failures were
/// sparse (#5029).
const PER_TRACK_SEED_RANGES: [core::ops::Range<u64>; 3] =
    [0..1_500, 1_000_000..1_000_200, 7_000_000..7_001_500];
/// Seeds that once failed the per-track-break variant: an untimed sample on a
/// lower-index track fed right after the PCR track's first new-base sample
/// went out ahead of the flagged PCR (#5029 review).
const PER_TRACK_REGRESSION_SEEDS: [u64; 5] = [253, 938, 1_144, 7_000_785, 7_000_916];
/// The PCR fill bound: longer than any generated stall, so no gap is left.
const MAX_PCR_FILL: Duration = Duration::from_secs(10);

/// A real `splice_null` cue.
fn splice_null() -> Vec<u8> {
    let section = scte35_splice::SpliceInfoSection::new_clear(
        scte35_splice::commands::AnyCommand::SpliceNull(scte35_splice::commands::SpliceNull),
        scte35_splice::descriptor_loop::SpliceDescriptorLoop::new(&[]),
    );
    broadcast_core::Serialize::try_to_bytes(&section).expect("a splice_null section")
}

/// `seed`'s stream through a fresh `TsMuxStage`: the first broken invariant,
/// or `Ok`.
fn run(seed: u64, tracks: &Tracks) -> Result<(), String> {
    run_generated(stream(seed, tracks, true), 0)
}

/// The report of a per-track break that moved the stream's origin.
const REANCHORED: &str = "per-track break below the stream origin; the stream re-anchored there";

/// `generated` through a fresh `TsMuxStage`: the first broken invariant, or
/// `Ok`. `reanchors` per-track breaks below the origin are expected to have
/// re-anchored the stream, as one coalesced report counting them; any other
/// damage fails.
fn run_generated(generated: Stream, reanchors: usize) -> Result<(), String> {
    let mut stage = TsMuxStage::new(Some(DEFAULT_PSI_INTERVAL), u64::MAX, MAX_PCR_FILL);
    let mut bytes = Vec::new();
    for input in generated.inputs {
        Stage::feed(&mut stage, input, Instant::ZERO).map_err(|e| format!("feed: {e}"))?;
        while let Some(output) = Stage::poll(&mut stage) {
            if let MuxOutput::Bytes(chunk) = output {
                bytes.extend_from_slice(&chunk);
            }
        }
    }
    Stage::finish(&mut stage).map_err(|e| format!("finish: {e}"))?;
    while let Some(output) = Stage::poll(&mut stage) {
        if let MuxOutput::Bytes(chunk) = output {
            bytes.extend_from_slice(&chunk);
        }
    }
    if reanchors > 0 {
        let damage = stage.take_damage().ok_or("no re-anchor reported")?;
        let ordinal = damage.location().ordinal();
        if damage.what() != REANCHORED || ordinal != u64::try_from(reanchors).ok() {
            return Err(format!(
                "damage: {} (ordinal {ordinal:?}, {reanchors} re-anchors expected)",
                damage.what()
            ));
        }
    }
    if let Some(damage) = stage.take_damage() {
        return Err(format!("damage: {}", damage.what()));
    }
    let psi_ms = u64::try_from(DEFAULT_PSI_INTERVAL.as_millis()).expect("small");
    let report = check(&bytes, psi_ms)?;
    if report.units != generated.units {
        return Err(format!(
            "{} units delivered of {}",
            report.units, generated.units
        ));
    }
    if report.flagged_pcrs != generated.breaks {
        return Err(format!(
            "{} flagged PCRs for {} breaks",
            report.flagged_pcrs, generated.breaks
        ));
    }
    Ok(())
}

/// #5029: the same streams with every seam given as one per-track
/// `Discontinuity` per announced track. A seam below the first origin moves
/// every track below it, so the muxer re-anchors the whole stream there as it
/// does at a full break (one flagged PCR) instead of clamping every later
/// sample to the origin.
#[test]
fn every_seeded_per_track_break_stream_keeps_the_ts_invariants() {
    per_track_seeds(PER_TRACK_SEED_RANGES.into_iter().flatten());
}

#[test]
fn per_track_break_regression_seeds_keep_the_ts_invariants() {
    per_track_seeds(PER_TRACK_REGRESSION_SEEDS.into_iter());
}

/// Two PCR-affecting track-set changes held together: the PSI written at
/// each change describes that change's own set, so no PCR stands on a PID
/// the PMT before it does not name (#5029).
#[test]
fn two_held_track_changes_each_write_their_own_set() {
    let tracks = Tracks::from_fixture(splice_null());
    for seed in SEED_RANGES[0].clone() {
        if let Err(violation) = run_generated(stream_two_changes(seed, &tracks), 0) {
            panic!("seed {seed}: {violation}");
        }
    }
}

/// Only the PCR track breaks while the other tracks carry on: each break is
/// one flagged PCR, every other invariant holds, and nothing is reported as
/// damage (#5029).
#[test]
fn a_pcr_track_break_alone_keeps_the_ts_invariants() {
    let tracks = Tracks::from_fixture(splice_null());
    let mut failed = Vec::new();
    for seed in SEED_RANGES.into_iter().flatten() {
        if let Err(violation) = run_generated(stream_pcr_track_breaks(seed, &tracks), 0) {
            failed.push((seed, violation));
        }
    }
    if let Some((seed, violation)) = failed.first() {
        panic!("{} seeds fail; seed {seed}: {violation}", failed.len());
    }
}

/// A break of the PCR track alone at which the programme jumps (#5029
/// review): an untimed video sample on the old base never spends the break's
/// mark, so the new base opens with one flagged PCR whatever the jump, PSI
/// keeps repeating, and only a jump past the PCR fill limit is reported, as
/// one PCR-gap damage per such break.
#[test]
fn a_pcr_track_break_with_a_jump_opens_one_flagged_base() {
    let tracks = Tracks::from_fixture(splice_null());
    let limit_ms = i64::try_from(MAX_PCR_FILL.as_millis()).expect("small");
    let mut failed = Vec::new();
    for seed in SEED_RANGES.into_iter().flatten() {
        let (generated, jumps) = stream_pcr_track_jumps(seed, &tracks);
        let gaps = jumps.iter().filter(|&&jump| jump > limit_ms).count();
        if let Err(violation) = run_jumps(generated, gaps) {
            failed.push((seed, jumps, violation));
        }
    }
    assert!(
        PCR_TRACK_JUMPS_MS.iter().any(|&jump| jump > limit_ms),
        "a jump past the fill limit is generated"
    );
    if let Some((seed, jumps, violation)) = failed.first() {
        panic!(
            "{} of {} seeds fail; seed {seed} (jumps {jumps:?} ms): {violation}",
            failed.len(),
            SEED_RANGES.iter().map(|r| r.end - r.start).sum::<u64>()
        );
    }
}

/// [`run_generated`] for [`stream_pcr_track_jumps`]: `gaps` PCR-gap damage
/// reports are expected, coalesced into one, and nothing else.
fn run_jumps(generated: Stream, gaps: usize) -> Result<(), String> {
    let mut stage = TsMuxStage::new(Some(DEFAULT_PSI_INTERVAL), u64::MAX, MAX_PCR_FILL);
    let mut bytes = Vec::new();
    for input in generated.inputs {
        Stage::feed(&mut stage, input, Instant::ZERO).map_err(|e| format!("feed: {e}"))?;
        while let Some(output) = Stage::poll(&mut stage) {
            if let MuxOutput::Bytes(chunk) = output {
                bytes.extend_from_slice(&chunk);
            }
        }
    }
    Stage::finish(&mut stage).map_err(|e| format!("finish: {e}"))?;
    while let Some(output) = Stage::poll(&mut stage) {
        if let MuxOutput::Bytes(chunk) = output {
            bytes.extend_from_slice(&chunk);
        }
    }
    if gaps > 0 {
        let damage = stage.take_damage().ok_or("no PCR-gap damage reported")?;
        if damage.kind() != broadcast_core::damage::DamageKind::LimitReached
            || damage.location().ordinal() != u64::try_from(gaps).ok()
        {
            return Err(format!(
                "damage: {} (ordinal {:?}, {gaps} gaps expected)",
                damage.what(),
                damage.location().ordinal()
            ));
        }
    }
    if let Some(damage) = stage.take_damage() {
        return Err(format!("damage: {}", damage.what()));
    }
    let psi_ms = u64::try_from(DEFAULT_PSI_INTERVAL.as_millis()).expect("small");
    let report = check(&bytes, psi_ms)?;
    if report.units != generated.units {
        return Err(format!(
            "{} units delivered of {}",
            report.units, generated.units
        ));
    }
    if report.flagged_pcrs != generated.breaks {
        return Err(format!(
            "{} flagged PCRs for {} breaks",
            report.flagged_pcrs, generated.breaks
        ));
    }
    Ok(())
}

/// Run each seed's per-track-break stream; fail naming how many broke and
/// the first.
fn per_track_seeds(seeds: impl Iterator<Item = u64>) {
    let tracks = Tracks::from_fixture(splice_null());
    let mut failed = Vec::new();
    let mut total = 0usize;
    for seed in seeds {
        total += 1;
        let generated = stream_per_track(seed, &tracks, true);
        let reanchors = generated.below_origin;
        if let Err(violation) = run_generated(generated, reanchors) {
            failed.push((seed, violation));
        }
    }
    if let Some((seed, violation)) = failed.first() {
        let generated = stream_per_track(*seed, &tracks, true);
        let seeds: Vec<u64> = failed.iter().map(|(seed, _)| *seed).collect();
        panic!(
            "{} of {total} seeds fail ({seeds:?}); seed {seed} (bases {:?} ms, PCR PID change {}): {violation}",
            failed.len(),
            generated.bases_ms,
            generated.pcr_pid_change
        );
    }
}

#[test]
fn every_seeded_multi_timeline_stream_keeps_the_ts_invariants() {
    let tracks = Tracks::from_fixture(splice_null());
    for seed in SEED_RANGES.into_iter().flatten() {
        if let Err(violation) = run(seed, &tracks) {
            let generated = stream(seed, &tracks, true);
            panic!(
                "seed {seed} (bases {:?} ms, PCR PID change {}): {violation}",
                generated.bases_ms, generated.pcr_pid_change
            );
        }
    }
}

/// Seconds the first timeline of the `next`-reset scenario starts at.
const OLD_TIMELINE_S: i64 = 3_600;
/// Video frames before the break: three seconds, so the data track's running
/// time on the old timeline lies well past the new timeline's.
const OLD_FRAMES: i64 = 75;
/// Video frames after the break.
const FRAMES: i64 = 10;
/// 90 kHz ticks in one 40 ms frame.
const FRAME_TICKS: i64 = 3_600;
/// The 90 kHz clock.
const CLOCK_HZ: i64 = 90_000;

/// A PES-carried data track (`stream_type` 0x06) whose samples may carry no
/// timing at all.
fn data_spec(id: u32) -> transmux::TrackSpec {
    transmux::TrackSpec::new(
        broadcast_core::ids::TrackId::new(id),
        test_harness::values::timescale(90_000),
        transmux::CodecConfig::Data {
            identity: transmux::ir::DataIdentity::Ts {
                stream_type: 0x06,
                descriptors: Vec::new(),
                carriage: transmux::ir::DataCarriage::Pes,
            },
        },
    )
}

/// A data track that sent a timed sample on the old timeline, then an
/// untimed one after a backward break: the untimed sample takes the new
/// timeline's running time, so no PCR fill runs ahead to the old timeline's
/// position and nothing steps back or is reported as damage.
#[test]
fn a_dts_less_sample_after_a_backward_break_takes_the_new_running_time() {
    use transmux::mux_stage::MuxInput;
    let tracks = Tracks::from_fixture(splice_null());
    let data = data_spec(tracks.video.track_id.value() + tracks.audio.track_id.value());
    let mut stage = TsMuxStage::new(Some(DEFAULT_PSI_INTERVAL), u64::MAX, MAX_PCR_FILL);
    let mut bytes = Vec::new();
    let video = |dts: i64| {
        transmux::Sample::new(
            vec![0, 0, 0, 2, 0x65, 0xAA],
            Some(dts),
            Some(dts),
            u32::try_from(FRAME_TICKS).ok(),
            true,
        )
        .expect("video timing")
    };
    let mut inputs = vec![
        MuxInput::Track(Box::new(tracks.video.clone())),
        MuxInput::Track(Box::new(data.clone())),
    ];
    let old = OLD_TIMELINE_S * CLOCK_HZ;
    for frame in 0..OLD_FRAMES {
        inputs.push(MuxInput::Sample {
            track: tracks.video.track_id,
            sample: video(old + frame * FRAME_TICKS),
        });
    }
    let last = old + (OLD_FRAMES - 1) * FRAME_TICKS;
    inputs.push(MuxInput::Sample {
        track: data.track_id,
        sample: transmux::Sample::timed(vec![0xAB; 8], last, last, core::num::NonZeroU32::new(1)),
    });
    inputs.push(MuxInput::Discontinuity { track: None });
    for frame in 0..FRAMES {
        inputs.push(MuxInput::Sample {
            track: tracks.video.track_id,
            sample: video(frame * FRAME_TICKS),
        });
        if frame == FRAMES / 2 {
            inputs.push(MuxInput::Sample {
                track: data.track_id,
                sample: transmux::Sample::new(vec![0xCD; 8], None, None, None, true)
                    .expect("untimed"),
            });
        }
    }
    for input in inputs {
        Stage::feed(&mut stage, input, Instant::ZERO).expect("feed");
        while let Some(output) = Stage::poll(&mut stage) {
            if let MuxOutput::Bytes(chunk) = output {
                bytes.extend_from_slice(&chunk);
            }
        }
    }
    Stage::finish(&mut stage).expect("finish");
    while let Some(output) = Stage::poll(&mut stage) {
        if let MuxOutput::Bytes(chunk) = output {
            bytes.extend_from_slice(&chunk);
        }
    }
    let damage = stage.take_damage().map(|d| d.what());
    assert_eq!(damage, None, "the break is reported as damage");
    let psi_ms = u64::try_from(DEFAULT_PSI_INTERVAL.as_millis()).expect("small");
    check(&bytes, psi_ms).expect("the stream keeps the TS invariants");
}

/// The PCR track's first sample of a new base carries the base's flagged
/// PCR; an untimed sample fed right after it, on a track whose carriage
/// keeps a PTS (teletext, ETSI EN 301 775 §4.3), is stamped at the running
/// time. Whatever the track's timescale (rounding the running time onto a
/// coarse one must not land it below the seam) and whether it was announced
/// before the video (a lower tie-break index) or after it, the flagged PCR
/// goes out first, or the teletext PES is read against the old base's
/// clock, two seconds behind (#5029 review).
#[test]
fn an_untimed_sample_at_the_seam_key_follows_the_flagged_pcr() {
    for timescale in [90_000, 1_000, 48_000] {
        for teletext_first in [true, false] {
            if let Err(violation) = untimed_at_the_seam(timescale, teletext_first) {
                panic!(
                    "teletext at {timescale} Hz, announced {} the video: {violation}",
                    if teletext_first { "before" } else { "after" }
                );
            }
        }
    }
}

/// One case of [`an_untimed_sample_at_the_seam_key_follows_the_flagged_pcr`].
fn untimed_at_the_seam(timescale: u32, teletext_first: bool) -> Result<(), String> {
    use transmux::mux_stage::MuxInput;
    const TELETEXT_TAG: u8 = 0x56;
    const FRAMES: i64 = 10;
    const JUMP_TICKS: i64 = 2 * CLOCK_HZ;
    let tracks = Tracks::from_fixture(splice_null());
    let mut teletext = data_spec(tracks.video.track_id.value() + 10);
    teletext.timescale = test_harness::values::timescale(timescale);
    if let transmux::CodecConfig::Data {
        identity: transmux::ir::DataIdentity::Ts { descriptors, .. },
    } = &mut teletext.config
    {
        *descriptors = vec![TELETEXT_TAG, 5, b'e', b'n', b'g', 0x09, 0x00];
    }
    let video = |dts: i64| {
        transmux::Sample::new(
            vec![0, 0, 0, 2, 0x65, 0xAA],
            Some(dts),
            Some(dts),
            u32::try_from(FRAME_TICKS).ok(),
            true,
        )
        .expect("video timing")
    };
    let mut inputs = if teletext_first {
        vec![
            MuxInput::Track(Box::new(teletext.clone())),
            MuxInput::Track(Box::new(tracks.video.clone())),
        ]
    } else {
        vec![
            MuxInput::Track(Box::new(tracks.video.clone())),
            MuxInput::Track(Box::new(teletext.clone())),
        ]
    };
    let start = OLD_TIMELINE_S * CLOCK_HZ;
    for frame in 0..FRAMES {
        inputs.push(MuxInput::Sample {
            track: tracks.video.track_id,
            sample: video(start + frame * FRAME_TICKS),
        });
    }
    inputs.push(MuxInput::Discontinuity {
        track: Some(tracks.video.track_id),
    });
    let resumed = start + FRAMES * FRAME_TICKS + JUMP_TICKS;
    for frame in 0..FRAMES {
        inputs.push(MuxInput::Sample {
            track: tracks.video.track_id,
            sample: video(resumed + frame * FRAME_TICKS),
        });
        if frame == 0 {
            inputs.push(MuxInput::Sample {
                track: teletext.track_id,
                sample: transmux::Sample::new(vec![0xAB; 46], None, None, None, true)
                    .expect("untimed"),
            });
        }
    }
    let mut stage = TsMuxStage::new(Some(DEFAULT_PSI_INTERVAL), u64::MAX, MAX_PCR_FILL);
    let mut bytes = Vec::new();
    for input in inputs {
        Stage::feed(&mut stage, input, Instant::ZERO).map_err(|e| format!("feed: {e}"))?;
        while let Some(output) = Stage::poll(&mut stage) {
            if let MuxOutput::Bytes(chunk) = output {
                bytes.extend_from_slice(&chunk);
            }
        }
    }
    Stage::finish(&mut stage).map_err(|e| format!("finish: {e}"))?;
    while let Some(output) = Stage::poll(&mut stage) {
        if let MuxOutput::Bytes(chunk) = output {
            bytes.extend_from_slice(&chunk);
        }
    }
    let psi_ms = u64::try_from(DEFAULT_PSI_INTERVAL.as_millis()).expect("small");
    let report = check(&bytes, psi_ms)?;
    if report.flagged_pcrs != 1 {
        return Err(format!(
            "{} flagged PCRs, one expected",
            report.flagged_pcrs
        ));
    }
    Ok(())
}

/// A contradictory input: only the PCR-carrying video breaks and jumps 15 s
/// ahead, while the audio carries on where it was. No timestamp is invented
/// to reconcile them (the audio keeps its own times, behind the new clock);
/// the jump past the PCR fill limit under a track that did not break is
/// reported as PCR-gap damage (#5029 review).
#[test]
fn a_pcr_track_jump_the_other_tracks_contradict_is_reported() {
    use transmux::mux_stage::MuxInput;
    const JUMP_TICKS: i64 = 15 * CLOCK_HZ;
    const AUDIO_FRAME: i64 = 1_024;
    let tracks = Tracks::from_fixture(splice_null());
    let audio_rate = i64::from(tracks.audio.timescale.get());
    let video = |dts: i64| {
        transmux::Sample::new(
            vec![0, 0, 0, 2, 0x65, 0xAA],
            Some(dts),
            Some(dts),
            u32::try_from(FRAME_TICKS).ok(),
            true,
        )
        .expect("video timing")
    };
    let audio = |index: i64| {
        let dts = OLD_TIMELINE_S * audio_rate + index * AUDIO_FRAME;
        transmux::Sample::new(
            vec![0x21, 0x10, 0x04, 0x60, 0x8C, 0x1C],
            Some(dts),
            Some(dts),
            Some(1_024),
            true,
        )
        .expect("audio timing")
    };
    let mut inputs = vec![
        MuxInput::Track(Box::new(tracks.audio.clone())),
        MuxInput::Track(Box::new(tracks.video.clone())),
    ];
    let start = OLD_TIMELINE_S * CLOCK_HZ;
    let mut audio_index = 0;
    for frame in 0..FRAMES {
        inputs.push(MuxInput::Sample {
            track: tracks.video.track_id,
            sample: video(start + frame * FRAME_TICKS),
        });
        inputs.push(MuxInput::Sample {
            track: tracks.audio.track_id,
            sample: audio(audio_index),
        });
        audio_index += 1;
    }
    inputs.push(MuxInput::Discontinuity {
        track: Some(tracks.video.track_id),
    });
    for frame in FRAMES..FRAMES * 2 {
        inputs.push(MuxInput::Sample {
            track: tracks.video.track_id,
            sample: video(start + frame * FRAME_TICKS + JUMP_TICKS),
        });
        inputs.push(MuxInput::Sample {
            track: tracks.audio.track_id,
            sample: audio(audio_index),
        });
        audio_index += 1;
    }
    let mut stage = TsMuxStage::new(Some(DEFAULT_PSI_INTERVAL), u64::MAX, MAX_PCR_FILL);
    for input in inputs {
        Stage::feed(&mut stage, input, Instant::ZERO).expect("feed");
        while Stage::poll(&mut stage).is_some() {}
    }
    Stage::finish(&mut stage).expect("finish");
    while Stage::poll(&mut stage).is_some() {}
    let damage = stage.take_damage().expect("the contradiction is reported");
    assert_eq!(
        damage.kind(),
        broadcast_core::damage::DamageKind::LimitReached,
        "reported as a PCR gap past the fill limit: {}",
        damage.what()
    );
}
