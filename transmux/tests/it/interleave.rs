//! `InterleaveStage`: order key, release rule, the caller's bound and its
//! damage report, over one shared table of cases.

use core::num::{NonZeroU32, NonZeroUsize};

use broadcast_bitstream::MpegAudioLayer;
use broadcast_core::damage::DamageKind;
use broadcast_core::ids::TrackId;
use broadcast_core::stage::{Instant, Stage};
use broadcast_core::timescale::Timescale;
use isobmff::mp4esds::{DecoderConfigDescriptor, ESDescriptor, EsdsBox};
use transmux::ir::{CodecConfig, DataCarriage, DataIdentity};
use transmux::mux_stage::{InterleaveLimits, InterleaveOrder, InterleaveStage, MuxInput};
use transmux::{Sample, TrackSpec};

/// An audio track: a media track, which holds the others until it is seen
/// past their samples.
fn spec(id: u32, scale: u32) -> TrackSpec {
    TrackSpec::new(
        TrackId::new(id),
        Timescale::try_new(scale).expect("non-zero timescale"),
        CodecConfig::MpegAudio {
            esds: EsdsBox {
                es_descriptor: ESDescriptor::new(
                    1,
                    0,
                    Some(DecoderConfigDescriptor::new(
                        0x6B, 0x05, false, 0, 0, 0, None,
                    )),
                    None,
                ),
            },
            layer: MpegAudioLayer::LayerII,
            channel_count: 2,
            sample_rate: 48_000,
            sample_size: 16,
        },
    )
}

/// An opaque data track (PES-carried, `stream_type` 0x06).
fn data_spec(id: u32, scale: u32) -> TrackSpec {
    TrackSpec::new(
        TrackId::new(id),
        Timescale::try_new(scale).expect("non-zero timescale"),
        CodecConfig::Data {
            identity: DataIdentity::Ts {
                stream_type: 6,
                descriptors: Vec::new(),
                carriage: DataCarriage::Pes,
            },
        },
    )
}

fn sample(dts: i64, duration: u32, bytes: usize) -> Sample {
    Sample::timed(vec![0u8; bytes], dts, dts, NonZeroU32::new(duration))
}

fn limits(samples: usize, bytes: usize) -> InterleaveLimits {
    InterleaveLimits::for_profile(broadcast_core::Profile::Headend)
        .with_max_held_samples(NonZeroUsize::new(samples).expect("non-zero"))
        .with_max_held_bytes(NonZeroUsize::new(bytes).expect("non-zero"))
}

fn stage(
    order: InterleaveOrder,
    limits: InterleaveLimits,
    tracks: &[(u32, u32)],
) -> InterleaveStage {
    let mut stage = InterleaveStage::new(limits, order);
    for &(id, scale) in tracks {
        stage
            .feed(MuxInput::Track(Box::new(spec(id, scale))), Instant::ZERO)
            .expect("announce");
    }
    while stage.poll().is_some() {}
    stage
}

fn drain(stage: &mut InterleaveStage, out: &mut Vec<(u32, i64)>) {
    while let Some(item) = stage.poll() {
        if let MuxInput::Sample { track, sample } = item {
            let dts = sample.timing.and_then(|t| t.dts()).expect("timed sample");
            out.push((track.value(), dts));
        }
    }
}

struct Case {
    name: &'static str,
    order: InterleaveOrder,
    tracks: &'static [(u32, u32)],
    input: &'static [(u32, i64, u32)],
    released_before_finish: usize,
    output: &'static [(u32, i64)],
}

const CASES: &[Case] = &[
    Case {
        name: "equal times leave in announcement order, not arrival order",
        order: InterleaveOrder::Arrival,
        tracks: &[(1, 1000), (2, 1000)],
        input: &[(2, 0, 10), (1, 0, 10), (1, 10, 10), (2, 10, 10)],
        released_before_finish: 4,
        output: &[(1, 0), (2, 0), (1, 10), (2, 10)],
    },
    Case {
        name: "times compare exactly across timescales",
        order: InterleaveOrder::Arrival,
        tracks: &[(1, 1000), (2, 90_000)],
        input: &[(1, 1, 1), (2, 80, 80), (1, 2, 1), (2, 160, 80)],
        released_before_finish: 4,
        output: &[(2, 80), (1, 1), (2, 160), (1, 2)],
    },
    Case {
        name: "a track seen past the candidate does not hold it back",
        order: InterleaveOrder::Arrival,
        tracks: &[(1, 1000), (2, 1000)],
        input: &[(1, 0, 10), (2, 0, 100), (1, 10, 10)],
        released_before_finish: 3,
        output: &[(1, 0), (2, 0), (1, 10)],
    },
    Case {
        name: "a track seen only up to the candidate holds back a later-announced track",
        order: InterleaveOrder::Arrival,
        tracks: &[(1, 1000), (2, 1000)],
        input: &[(1, 0, 5), (2, 5, 5)],
        released_before_finish: 1,
        output: &[(1, 0), (2, 5)],
    },
    Case {
        name: "a silent track holds the merge until finish",
        order: InterleaveOrder::Arrival,
        tracks: &[(1, 1000), (2, 1000)],
        input: &[(1, 0, 10), (1, 10, 10)],
        released_before_finish: 0,
        output: &[(1, 0), (1, 10)],
    },
    Case {
        name: "sorted within track puts a late sample back in decode order",
        order: InterleaveOrder::SortedWithinTrack,
        tracks: &[(1, 1000), (2, 1000)],
        input: &[(1, 20, 10), (1, 10, 10), (2, 0, 100)],
        released_before_finish: 3,
        output: &[(2, 0), (1, 10), (1, 20)],
    },
];

#[test]
fn the_shared_order_and_release_table() {
    for case in CASES {
        let mut stage = stage(case.order, limits(100, 1 << 20), case.tracks);
        let mut out = Vec::new();
        for &(track, dts, duration) in case.input {
            stage
                .feed(
                    MuxInput::Sample {
                        track: TrackId::new(track),
                        sample: sample(dts, duration, 4),
                    },
                    Instant::ZERO,
                )
                .expect("feed");
            drain(&mut stage, &mut out);
        }
        assert_eq!(
            out.len(),
            case.released_before_finish,
            "{}: released before finish",
            case.name
        );
        stage.finish().expect("finish");
        drain(&mut stage, &mut out);
        assert_eq!(out, case.output, "{}", case.name);
        assert!(stage.take_damage().is_none(), "{}: no damage", case.name);
    }
}

#[test]
fn held_bytes_stay_within_the_callers_limit_and_nothing_is_dropped() {
    let mut stage = stage(
        InterleaveOrder::Arrival,
        limits(1000, 10),
        &[(1, 1000), (2, 1000)],
    );
    let mut out = Vec::new();
    for index in 0..20 {
        stage
            .feed(
                MuxInput::Sample {
                    track: TrackId::new(1),
                    sample: sample(index * 10, 10, 4),
                },
                Instant::ZERO,
            )
            .expect("feed");
        assert!(
            stage.held_bytes() <= 10,
            "held {} bytes",
            stage.held_bytes()
        );
        drain(&mut stage, &mut out);
    }
    stage.finish().expect("finish");
    drain(&mut stage, &mut out);
    let expected: Vec<(u32, i64)> = (0..20).map(|index| (1, index * 10)).collect();
    assert_eq!(out, expected);
    assert!(stage.degraded_releases() > 0);
}

#[test]
fn a_silent_track_is_a_bounded_hold_and_a_damage_report() {
    let mut stage = stage(
        InterleaveOrder::Arrival,
        limits(3, 1 << 20),
        &[(1, 1000), (2, 1000)],
    );
    let mut out = Vec::new();
    for index in 0..10 {
        stage
            .feed(
                MuxInput::Sample {
                    track: TrackId::new(1),
                    sample: sample(index * 10, 10, 4),
                },
                Instant::ZERO,
            )
            .expect("feed");
        assert!(stage.held_samples() <= 3);
        drain(&mut stage, &mut out);
    }
    assert_eq!(out.len(), 7);
    assert_eq!(stage.degraded_releases(), 7);
    let damage = stage.take_damage().expect("the limit is reported");
    assert_eq!(damage.kind(), DamageKind::LimitReached);
    assert_eq!(
        damage.location().track(),
        Some(broadcast_core::ids::TrackId::new(1))
    );
    assert_eq!(damage.location().ordinal(), Some(7));
    assert!(stage.take_damage().is_none());
    stage.finish().expect("finish");
    drain(&mut stage, &mut out);
    assert_eq!(out.len(), 10);
}

#[test]
fn a_sample_of_an_unannounced_track_is_a_typed_error() {
    let mut stage = stage(InterleaveOrder::Arrival, limits(3, 100), &[(1, 1000)]);
    let error = stage
        .feed(
            MuxInput::Sample {
                track: TrackId::new(9),
                sample: sample(0, 1, 1),
            },
            Instant::ZERO,
        )
        .expect_err("refused");
    assert!(matches!(error, transmux::Error::UnannouncedTrack { .. }));
}

#[test]
fn a_discontinuity_releases_everything_held_then_passes() {
    let mut stage = stage(
        InterleaveOrder::Arrival,
        limits(100, 1 << 20),
        &[(1, 1000), (2, 1000)],
    );
    stage
        .feed(
            MuxInput::Sample {
                track: TrackId::new(1),
                sample: sample(0, 10, 4),
            },
            Instant::ZERO,
        )
        .expect("feed");
    stage
        .feed(MuxInput::Discontinuity { track: None }, Instant::ZERO)
        .expect("feed");
    assert!(matches!(stage.poll(), Some(MuxInput::Sample { .. })));
    assert!(matches!(
        stage.poll(),
        Some(MuxInput::Discontinuity { track: None })
    ));
    assert!(stage.poll().is_none());
}

#[test]
fn output_is_a_permutation_of_input_keeping_each_tracks_order() {
    let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut next = move |bound: u64| {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (state >> 33) % bound
    };
    for round in 0..200u64 {
        let samples_limit = 1 + usize::try_from(next(8)).expect("small");
        let bytes_limit = 4 + usize::try_from(next(40)).expect("small");
        let mut stage = stage(
            InterleaveOrder::Arrival,
            limits(samples_limit, bytes_limit),
            &[(1, 1000), (2, 90_000), (3, 48_000)],
        );
        let mut clocks = [0i64; 3];
        let mut fed: Vec<Vec<i64>> = vec![Vec::new(); 3];
        let mut out = Vec::new();
        for _ in 0..(10 + next(40)) {
            let index = usize::try_from(next(3)).expect("small");
            let step = 1 + i64::try_from(next(50)).expect("small");
            let dts = clocks[index];
            clocks[index] += step;
            fed[index].push(dts);
            stage
                .feed(
                    MuxInput::Sample {
                        track: TrackId::new(u32::try_from(index + 1).expect("small")),
                        sample: sample(
                            dts,
                            u32::try_from(step).expect("small"),
                            1 + usize::try_from(next(6)).expect("small"),
                        ),
                    },
                    Instant::ZERO,
                )
                .expect("feed");
            drain(&mut stage, &mut out);
        }
        stage.finish().expect("finish");
        drain(&mut stage, &mut out);
        for (index, expected) in fed.iter().enumerate() {
            let id = u32::try_from(index + 1).expect("small");
            let got: Vec<i64> = out
                .iter()
                .filter(|(track, _)| *track == id)
                .map(|(_, dts)| *dts)
                .collect();
            assert_eq!(&got, expected, "round {round} track {id}");
        }
    }
}

/// A sample with no timing at all (a section-carried sample).
fn untimed_sample(bytes: usize) -> Sample {
    Sample::new(vec![0u8; bytes], None, None, None, true).expect("untimed sample")
}

/// A track whose samples carry no timing at all (no `dts`, no duration) has
/// no decode time to place it by: once it has produced a sample, it does not
/// hold the other tracks' samples back.
#[test]
fn an_untimed_track_does_not_hold_the_other_tracks() {
    let mut stage = stage(
        InterleaveOrder::Arrival,
        limits(100, 1 << 20),
        &[(1, 1000), (2, 1000)],
    );
    stage
        .feed(
            MuxInput::Sample {
                track: TrackId::new(2),
                sample: untimed_sample(4),
            },
            Instant::ZERO,
        )
        .expect("untimed sample");
    for dts in [0, 10, 20] {
        stage
            .feed(
                MuxInput::Sample {
                    track: TrackId::new(1),
                    sample: sample(dts, 10, 4),
                },
                Instant::ZERO,
            )
            .expect("timed sample");
    }
    let mut out = Vec::new();
    while let Some(item) = stage.poll() {
        if let MuxInput::Sample { track, sample } = item {
            out.push((track.value(), sample.timing.and_then(|t| t.dts())));
        }
    }
    assert_eq!(
        out,
        vec![(1, Some(0)), (2, None), (1, Some(10)), (1, Some(20))],
        "the timed track's samples leave without waiting for the untimed track; the untimed sample has no decode time and takes the track's running time"
    );
}

/// Feed track 1 samples every 10 ms up to `until`, returning the most samples
/// held after any feed.
fn feed_track_one(stage: &mut InterleaveStage, until: i64) -> usize {
    let mut max_held = 0;
    for dts in (0..until).step_by(10) {
        stage
            .feed(
                MuxInput::Sample {
                    track: TrackId::new(1),
                    sample: sample(dts, 10, 4),
                },
                Instant::ZERO,
            )
            .expect("feed");
        max_held = max_held.max(stage.held_samples());
        while stage.poll().is_some() {}
    }
    max_held
}

/// A track announced as data, not audio or video, never holds the media
/// tracks, though it has sent nothing.
#[test]
fn a_silent_data_track_announced_holds_nothing() {
    let mut stage = InterleaveStage::new(limits(100, 1 << 20), InterleaveOrder::Arrival);
    for spec in [spec(1, 1000), data_spec(2, 1000)] {
        stage
            .feed(MuxInput::Track(Box::new(spec)), Instant::ZERO)
            .expect("announce");
    }
    assert_eq!(feed_track_one(&mut stage, 500), 0);
    assert!(stage.take_damage().is_none());
}

/// A silent media track is given up on once the held sample trails the
/// latest by more than the caller's lead, with one damage report naming it,
/// and holds nothing after that until it sends again.
#[test]
fn a_silent_media_track_costs_at_most_the_lead() {
    let mut stage = stage(
        InterleaveOrder::Arrival,
        limits(10_000, 1 << 20).with_max_lead(core::time::Duration::from_millis(100)),
        &[(1, 1000), (2, 1000)],
    );
    let max_held = feed_track_one(&mut stage, 2_000);
    assert!(max_held <= 11, "held {max_held} samples past a 100 ms lead");
    assert_eq!(stage.held_samples(), 0);
    let damage = stage.take_damage().expect("the silent track is reported");
    assert_eq!(damage.kind(), DamageKind::LimitReached);
    assert_eq!(damage.location().track(), Some(TrackId::new(2)));
    assert_eq!(damage.location().ordinal(), Some(1));
    assert!(stage.take_damage().is_none());
    stage
        .feed(
            MuxInput::Sample {
                track: TrackId::new(2),
                sample: sample(2_000, 10, 4),
            },
            Instant::ZERO,
        )
        .expect("the track returns");
    stage
        .feed(
            MuxInput::Sample {
                track: TrackId::new(1),
                sample: sample(2_100, 10, 4),
            },
            Instant::ZERO,
        )
        .expect("feed");
    assert_eq!(
        stage.held_samples(),
        1,
        "a track that sends again holds the others again"
    );
}

/// A media track whose last sample carried no timing stops holding the
/// others, and holds them again once it sends a timed sample.
#[test]
fn a_media_track_is_reevaluated_when_it_sends_timed_samples() {
    let mut stage = stage(
        InterleaveOrder::Arrival,
        limits(100, 1 << 20),
        &[(1, 1000), (2, 1000)],
    );
    stage
        .feed(
            MuxInput::Sample {
                track: TrackId::new(2),
                sample: untimed_sample(4),
            },
            Instant::ZERO,
        )
        .expect("untimed");
    assert_eq!(feed_track_one(&mut stage, 30), 0);
    stage
        .feed(
            MuxInput::Sample {
                track: TrackId::new(2),
                sample: sample(30, 10, 4),
            },
            Instant::ZERO,
        )
        .expect("timed");
    while stage.poll().is_some() {}
    stage
        .feed(
            MuxInput::Sample {
                track: TrackId::new(1),
                sample: sample(50, 10, 4),
            },
            Instant::ZERO,
        )
        .expect("feed");
    assert_eq!(stage.held_samples(), 1, "the timed track holds again");
}

/// Media seconds the first timeline of the restart scenario starts at.
const BEFORE_BREAK_MS: i64 = 3_600_000;
/// Samples each track sends on either side of the break.
const RESTART_SAMPLES: i64 = 250;
/// How far track 2 runs ahead of track 1 in the feed, in milliseconds.
const RESTART_SKEW_MS: i64 = 20;
/// The step between one track's samples, in milliseconds.
const RESTART_STEP_MS: i64 = 10;

/// Feed both tracks from `origin` ms, track 2 `RESTART_SKEW_MS` ahead, and
/// collect the released `(track, dts)` pairs.
fn feed_restart_timeline(stage: &mut InterleaveStage, origin: i64, out: &mut Vec<(u32, i64)>) {
    for step in 0..RESTART_SAMPLES {
        let at = origin + step * RESTART_STEP_MS;
        for (track, dts) in [(2, at + RESTART_SKEW_MS), (1, at)] {
            stage
                .feed(
                    MuxInput::Sample {
                        track: TrackId::new(track),
                        sample: sample(dts, 10, 4),
                    },
                    Instant::ZERO,
                )
                .expect("feed");
            drain(stage, out);
        }
    }
}

/// A source restart (a backward `Discontinuity`) starts the lead comparison
/// afresh: the new timeline keeps decode order and is never reported as
/// trailing the old one.
#[test]
fn a_backward_discontinuity_resets_the_lead_reference() {
    let mut stage = stage(
        InterleaveOrder::Arrival,
        limits(10_000, 1 << 20).with_max_lead(core::time::Duration::from_secs(1)),
        &[(1, 1000), (2, 1000)],
    );
    let mut before = Vec::new();
    feed_restart_timeline(&mut stage, BEFORE_BREAK_MS, &mut before);
    while stage.take_damage().is_some() {}
    stage
        .feed(MuxInput::Discontinuity { track: None }, Instant::ZERO)
        .expect("break");
    drain(&mut stage, &mut before);
    let mut after = Vec::new();
    feed_restart_timeline(&mut stage, 0, &mut after);
    let inversions = after
        .windows(2)
        .filter(|pair| pair[1].1 < pair[0].1)
        .count();
    let mut damage = 0;
    while stage.take_damage().is_some() {
        damage += 1;
    }
    assert_eq!(
        (inversions, damage),
        (0, 0),
        "inversions and damage after the restart"
    );
}

/// An SCTE-35-style untimed sample on a data track, sent before the first
/// media sample at startup and again after a restart, is never compared with
/// the lead: no damage, and it leaves ahead of the media that follows it.
#[test]
fn an_untimed_sample_never_takes_part_in_the_lead() {
    let mut stage = InterleaveStage::new(
        limits(10_000, 1 << 20).with_max_lead(core::time::Duration::from_secs(1)),
        InterleaveOrder::Arrival,
    );
    for spec in [spec(1, 1000), spec(2, 1000), data_spec(3, 90_000)] {
        stage
            .feed(MuxInput::Track(Box::new(spec)), Instant::ZERO)
            .expect("announce");
    }
    while stage.poll().is_some() {}
    let mut out: Vec<(u32, Option<i64>)> = Vec::new();
    let run = |stage: &mut InterleaveStage, out: &mut Vec<(u32, Option<i64>)>, origin: i64| {
        stage
            .feed(
                MuxInput::Sample {
                    track: TrackId::new(3),
                    sample: untimed_sample(4),
                },
                Instant::ZERO,
            )
            .expect("cue");
        for step in 0..RESTART_SAMPLES {
            let at = origin + step * RESTART_STEP_MS;
            for (track, dts) in [(2, at + RESTART_SKEW_MS), (1, at)] {
                stage
                    .feed(
                        MuxInput::Sample {
                            track: TrackId::new(track),
                            sample: sample(dts, 10, 4),
                        },
                        Instant::ZERO,
                    )
                    .expect("feed");
            }
        }
        stage.finish().expect("finish");
        while let Some(item) = stage.poll() {
            if let MuxInput::Sample { track, sample } = item {
                out.push((track.value(), sample.timing.and_then(|t| t.dts())));
            }
        }
    };
    run(&mut stage, &mut out, BEFORE_BREAK_MS);
    assert_eq!(
        out.first(),
        Some(&(3, None)),
        "the cue leaves first at startup"
    );
    assert!(stage.take_damage().is_none(), "no damage at startup");
    stage
        .feed(MuxInput::Discontinuity { track: None }, Instant::ZERO)
        .expect("break");
    while stage.poll().is_some() {}
    out.clear();
    run(&mut stage, &mut out, 0);
    let cue = out
        .iter()
        .position(|entry| *entry == (3, None))
        .expect("the cue after the break");
    assert!(
        out[..cue].iter().all(|(_, dts)| *dts == Some(0)),
        "only media at the cue's own time leave before it: {:?}",
        &out[..=cue]
    );
    assert!(stage.take_damage().is_none(), "no damage after the break");
}

/// An untimed cue on a track whose last timed sample was on the old
/// timeline, sent after a backward `Discontinuity`, takes the new timeline's
/// start, not the old track's running time: it is not held behind the new
/// media.
#[test]
fn an_untimed_cue_after_a_backward_break_is_not_held() {
    let mut stage = InterleaveStage::new(limits(10_000, 1 << 20), InterleaveOrder::Arrival);
    for spec in [spec(1, 1000), spec(2, 1000), data_spec(3, 1000)] {
        stage
            .feed(MuxInput::Track(Box::new(spec)), Instant::ZERO)
            .expect("announce");
    }
    for (track, dts) in [
        (3, BEFORE_BREAK_MS),
        (1, BEFORE_BREAK_MS),
        (2, BEFORE_BREAK_MS),
    ] {
        stage
            .feed(
                MuxInput::Sample {
                    track: TrackId::new(track),
                    sample: sample(dts, 10, 4),
                },
                Instant::ZERO,
            )
            .expect("old timeline");
    }
    stage
        .feed(MuxInput::Discontinuity { track: None }, Instant::ZERO)
        .expect("break");
    while stage.poll().is_some() {}
    stage
        .feed(
            MuxInput::Sample {
                track: TrackId::new(3),
                sample: untimed_sample(4),
            },
            Instant::ZERO,
        )
        .expect("cue");
    let mut cue_released = false;
    for step in 0..RESTART_SAMPLES {
        for track in [1, 2] {
            stage
                .feed(
                    MuxInput::Sample {
                        track: TrackId::new(track),
                        sample: sample(step * RESTART_STEP_MS, 10, 4),
                    },
                    Instant::ZERO,
                )
                .expect("new timeline");
        }
        while let Some(item) = stage.poll() {
            if let MuxInput::Sample { track, .. } = item {
                cue_released |= track == TrackId::new(3);
            }
        }
    }
    assert!(
        cue_released,
        "the cue is held behind the whole new timeline"
    );
}
