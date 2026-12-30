//! The latency budget of the shared pacing core (#5017/#5019): a chunked
//! producer that delivers a chunk of media at once every chunk period is
//! paced smoothly when the caller's budget covers the chunk, and at the live
//! edge (bursting each chunk's early part) when the budget is zero.

use core::time::Duration;

use broadcast_common::clock33::{Clock27, PCR_HZ};
use broadcast_core::Profile;
use broadcast_core::stage::Instant;
use buffering_runtime::pacer::{
    PacerConfig, PcrPacer, RTP_DEFAULT_CLOCK_RATE as RATE, RtpPacingEvent, RtpSendPacer,
    RtpSpreadConfig,
};

const NS_PER_MS: u64 = 1_000_000;
const FRAME_MS: u64 = 40;
const CHUNK_FRAMES: u64 = 12;
const CHUNK_MS: u64 = FRAME_MS * CHUNK_FRAMES;
const START_MS: u64 = 10_000;
const MINUTES: u64 = 10;
const WARM_UP_MS: u64 = 3_000;
const PACKETS: u32 = 20;
const RESTART_JUMP_TICKS: u64 = 90_000 * 10;
/// A short need memory, so the decay mechanics show within a short run.
const SHORT_DECAY_WINDOWS: u32 = 5;

fn with_budget(config: PacerConfig, budget: Duration) -> PacerConfig {
    config.with_latency_budget(budget).unwrap()
}

/// Decode position `k` of a 25 fps stream delivered in 480 ms chunks: a
/// chunk arrives once its last frame exists. The stream starts with the last
/// frame of a chunk, so the first reading is the least delayed.
fn chunk_arrival_ms(k: u64) -> u64 {
    let position = k + CHUNK_FRAMES - 1;
    START_MS + (position / CHUNK_FRAMES) * CHUNK_MS
}

/// A source restart at decode position `at`: a send clock jump beyond the
/// step limit, or a flagged discontinuity with the send clock restarting at
/// `base` (or continuing when `None`).
#[derive(Clone, Copy, Debug)]
enum Restart {
    Jump(u64),
    Discontinuity { at: u64, base: Option<u64> },
}

struct RtpRun {
    first_release: Vec<u64>,
    late_frames: Vec<usize>,
    whole_frame_bursts: Vec<usize>,
    reanchors: u64,
    whole_frame_bursts_after_warm_up: usize,
    late_after_warm_up: usize,
    worst_added_latency: u64,
    arrivals: Vec<u64>,
    latencies: Vec<u64>,
}

/// The two phases after a re-anchor at decode position `at`, asserted on
/// every frame from it on. While the anchor slews out the re-anchoring
/// frame's excess (at most one chunk span, itself at most the budget, since
/// that frame cannot be known to be its chunk's least delayed), a frame's
/// latency is at most twice the budget plus one interval plus `max_hold`.
/// Once `budget / max_slew_rate` plus one drift window has elapsed it is
/// back within the budget plus one interval plus `max_hold`. No frame
/// bursts whole in either phase.
fn assert_reanchor_phases(run: &RtpRun, config: PacerConfig, at: u64, what: &str) {
    let max_hold = u64::try_from(
        RtpSpreadConfig::for_profile(Profile::Server)
            .max_hold
            .as_nanos(),
    )
    .unwrap();
    let budget = u64::try_from(config.latency_budget.as_nanos()).unwrap();
    let normal = budget + FRAME_MS * NS_PER_MS + max_hold;
    let transient = normal + budget;
    let rate = u64::try_from(config.max_slew_rate.as_nanos()).unwrap();
    let settle = budget * 1_000 / (rate / NS_PER_MS)
        + u64::try_from(config.drift_rebase_interval.as_nanos()).unwrap();
    let index = usize::try_from(at).unwrap();
    let reanchored = run.arrivals[index];
    for (frame, latency) in run.latencies.iter().enumerate().skip(index) {
        let bound = if run.arrivals[frame] < reanchored + settle {
            transient
        } else {
            normal
        };
        assert!(
            *latency <= bound,
            "{what}: frame {frame} latency {latency} ns > {bound} ({} ms after the re-anchor)",
            (run.arrivals[frame] - reanchored) / NS_PER_MS
        );
    }
    let bursts: Vec<&usize> = run
        .whole_frame_bursts
        .iter()
        .filter(|frame| **frame >= index)
        .collect();
    assert!(bursts.is_empty(), "{what}: whole-frame bursts {bursts:?}");
}

fn chunked_rtp(config: PacerConfig) -> RtpRun {
    chunked_rtp_with(config, None, None)
}

/// The chunked run; from decode position `restart` on (if any) the send clock
/// jumps forward by more than the step limit, a source restart that
/// re-anchors once.
/// From decode position `delay.0` on (if any) every arrival is a further
/// `delay.1` ms late, a lasting rise in arrival delay.
fn chunked_rtp_with(
    config: PacerConfig,
    restart: Option<Restart>,
    delay: Option<(u64, u64)>,
) -> RtpRun {
    let mut pacer: RtpSendPacer<u32> =
        RtpSendPacer::new(config, RtpSpreadConfig::for_profile(Profile::Server), RATE).unwrap();
    let frames = MINUTES * 60 * 1_000 / FRAME_MS;
    let arrivals: Vec<u64> = (0..frames)
        .map(|k| {
            let extra = delay.filter(|(from, _)| k >= *from).map_or(0, |(_, ms)| ms);
            (chunk_arrival_ms(k) + extra) * NS_PER_MS
        })
        .collect();
    let mut releases: Vec<Vec<u64>> = vec![Vec::new(); usize::try_from(frames).unwrap()];
    let mut late = vec![false; releases.len()];
    let mut next = 0usize;
    let mut now = 0u64;
    loop {
        let arrival = arrivals.get(next).copied();
        let deadline = pacer.next_deadline().map(|d| d.as_nanos());
        let event = match (arrival, deadline) {
            (Some(a), Some(d)) => a.min(d),
            (Some(a), None) => a,
            (None, Some(d)) => d,
            (None, None) => break,
        };
        now = now.max(event);
        while arrivals.get(next).is_some_and(|a| *a <= now) {
            let tag = u32::try_from(next).unwrap();
            let packets = (0..PACKETS).map(|i| tag * 1_000 + i).collect();
            let k = next as u64;
            let continuing = k * FRAME_MS * 90;
            let send_ts = match restart {
                Some(Restart::Jump(at)) if k >= at => continuing + RESTART_JUMP_TICKS,
                Some(Restart::Discontinuity { at, base }) if k >= at => {
                    if k == at {
                        pacer.on_discontinuity();
                    }
                    base.map_or(continuing, |base| base + (k - at) * FRAME_MS * 90)
                }
                _ => continuing,
            };
            let send_ts = u32::try_from(send_ts % (1 << 32)).unwrap();
            pacer
                .push_frame(packets, send_ts, Instant::from_nanos(now))
                .unwrap();
            late[next] = pacer
                .take_events()
                .iter()
                .any(|event| matches!(event, RtpPacingEvent::Late { .. }));
            next += 1;
        }
        while let Some(packet) = pacer.poll(Instant::from_nanos(now)) {
            releases[usize::try_from(packet / 1_000).unwrap()].push(now);
        }
    }
    let warm = (START_MS + WARM_UP_MS) * NS_PER_MS;
    let mut run = RtpRun {
        first_release: Vec::new(),
        late_frames: Vec::new(),
        whole_frame_bursts: Vec::new(),
        reanchors: pacer.stats().reanchors,
        whole_frame_bursts_after_warm_up: 0,
        late_after_warm_up: 0,
        worst_added_latency: 0,
        arrivals: arrivals.clone(),
        latencies: releases
            .iter()
            .zip(&arrivals)
            .map(|(at, arrival)| at[at.len() - 1] - arrival)
            .collect(),
    };
    for (index, at) in releases.iter().enumerate() {
        assert_eq!(at.len(), PACKETS as usize, "frame {index}");
        run.first_release.push(at[0]);
        if late[index] {
            run.late_frames.push(index);
        }
        if at.first() == at.last() {
            run.whole_frame_bursts.push(index);
        }
        if arrivals[index] < warm {
            continue;
        }
        if at.first() == at.last() {
            run.whole_frame_bursts_after_warm_up += 1;
        }
        if late[index] {
            run.late_after_warm_up += 1;
        }
        run.worst_added_latency = run.worst_added_latency.max(at[0] - arrivals[index]);
    }
    run
}

#[test]
fn a_chunked_producer_is_paced_smoothly_within_an_rtp_budget_that_covers_the_chunk() {
    let config = PacerConfig::for_rtp_profile(Profile::Server);
    assert!(config.latency_budget >= Duration::from_millis(CHUNK_MS));
    let run = chunked_rtp(config);
    assert_eq!(run.whole_frame_bursts_after_warm_up, 0, "no frame bursts");
    assert_eq!(run.late_after_warm_up, 0, "no Late");
    assert!(
        run.worst_added_latency <= (CHUNK_MS + FRAME_MS) * NS_PER_MS,
        "added latency {} ns",
        run.worst_added_latency
    );
    for pair in run
        .first_release
        .windows(2)
        .skip(usize::try_from(WARM_UP_MS / FRAME_MS * 2).unwrap())
    {
        assert_eq!(
            pair[1] - pair[0],
            FRAME_MS * NS_PER_MS,
            "frames one interval apart"
        );
    }
}

#[test]
fn a_zero_budget_keeps_the_live_edge_and_bursts_each_chunk() {
    let run = chunked_rtp(with_budget(
        PacerConfig::for_rtp_profile(Profile::Server),
        Duration::ZERO,
    ));
    let chunks = (MINUTES * 60 * 1_000 - WARM_UP_MS) / CHUNK_MS;
    assert!(
        run.whole_frame_bursts_after_warm_up >= usize::try_from(chunks).unwrap(),
        "least-delayed pacing bursts each chunk's early frames: {}",
        run.whole_frame_bursts_after_warm_up
    );
    assert!(run.worst_added_latency <= FRAME_MS * NS_PER_MS);
}

#[test]
fn a_chunked_pcr_stream_is_smooth_within_a_budget_that_covers_the_chunk() {
    let config = with_budget(
        PacerConfig::for_profile(Profile::Server),
        Duration::from_millis(CHUNK_MS + FRAME_MS),
    );
    let mut pacer = PcrPacer::new(config).unwrap();
    let window_ms = u64::try_from(config.drift_rebase_interval.as_millis()).unwrap();
    let warm = (START_MS + window_ms + 2 * CHUNK_MS) * NS_PER_MS;
    let pcrs = MINUTES * 60 * 1_000 / FRAME_MS;
    let ticks_per_frame = FRAME_MS * PCR_HZ / 1_000;
    let mut previous: Option<u64> = None;
    let mut checked = 0u64;
    for k in 0..pcrs {
        let now = chunk_arrival_ms(k) * NS_PER_MS;
        let release = pacer.observe(
            Some(Clock27::from_27mhz_wrapping(k * ticks_per_frame)),
            Instant::from_nanos(now),
        );
        let at = release.at().unwrap().as_nanos();
        if now >= warm {
            let gap = at - previous.unwrap();
            assert_eq!(
                gap,
                FRAME_MS * NS_PER_MS,
                "PCR {k}: released {gap} ns after the previous"
            );
            checked += 1;
        }
        previous = Some(at);
    }
    assert!(checked > pcrs / 2);
    assert_eq!(pacer.stats().reanchors, 0);
}

#[test]
fn the_budget_must_sit_below_the_offset_cap_and_decay_needs_a_window() {
    let config = PacerConfig::for_rtp_profile(Profile::Server);
    assert!(
        config
            .with_latency_budget(config.max_anchor_offset)
            .is_err()
    );
    assert!(
        config
            .with_latency_budget(config.max_anchor_offset - Duration::from_millis(1))
            .is_ok()
    );
    assert!(config.with_latency_decay_windows(0).is_err());
    assert_eq!(
        PacerConfig::for_profile(Profile::Server).latency_budget,
        Duration::ZERO,
        "the PCR preset keeps the live edge"
    );
}

#[test]
fn the_held_latency_rises_at_once_and_decays_only_after_the_decay_windows() {
    use buffering_runtime::pacer::{PacerClock, PacerCore, Reading};
    let config = PacerConfig::for_rtp_profile(Profile::Server)
        .with_latency_decay_windows(SHORT_DECAY_WINDOWS)
        .unwrap();
    let window_ms = u64::try_from(config.drift_rebase_interval.as_millis()).unwrap();
    let tolerance = config.drift_rebase_tolerance;
    let mut core = PacerCore::new(config, PacerClock::rtp(RATE)).unwrap();
    let readings_per_window = window_ms / FRAME_MS;
    let delayed = Duration::from_millis(300);
    let mut held = Vec::new();
    for k in 0..readings_per_window * 12 {
        let late = if k == readings_per_window / 2 {
            delayed
        } else {
            Duration::ZERO
        };
        let now = Instant::from_nanos((START_MS + k * FRAME_MS) * NS_PER_MS)
            .checked_add(late)
            .unwrap();
        let ts = u32::try_from(k * FRAME_MS * 90).unwrap();
        core.observe(Reading::rtp(ts, RATE, now)).unwrap();
        if (k + 1) % readings_per_window == 0 {
            held.push(core.stats().latency);
        }
    }
    assert_eq!(
        held[0],
        Duration::ZERO,
        "the first window closes on its first reading after"
    );
    assert_eq!(held[1], delayed, "the need rises at once");
    let decay_from = 1 + usize::try_from(config.latency_decay_windows).unwrap();
    for (window, latency) in held.iter().enumerate().skip(2).take(decay_from - 2) {
        assert_eq!(
            *latency, delayed,
            "window {window}: no decay before the decay windows"
        );
    }
    assert_eq!(
        held[decay_from],
        delayed - tolerance,
        "the decay starts exactly at window {decay_from}: {held:?}"
    );
    for pair in held.windows(2).skip(decay_from - 1) {
        assert!(pair[1] <= pair[0], "{held:?}");
        assert!(
            pair[0] - pair[1] <= tolerance,
            "decays by at most the deadband: {held:?}"
        );
    }
    assert!(held[held.len() - 1] < delayed, "it does decay: {held:?}");
    assert_eq!(core.stats().reanchors, 0);
}

#[test]
fn a_reanchor_keeps_the_held_latency_so_a_chunked_stream_never_bursts_after_it() {
    let restart = 12 * 400 + 5;
    let config = PacerConfig::for_rtp_profile(Profile::Server);
    let run = chunked_rtp_with(config, Some(Restart::Jump(restart)), None);
    assert_eq!(run.reanchors, 1, "the restart re-anchors once");
    assert_reanchor_phases(&run, config, restart, "re-anchor");
}

#[test]
fn an_offset_cap_reanchor_lands_on_the_held_latency() {
    use buffering_runtime::pacer::{PacerClock, PacerCore, PacerEvent, Reading};
    let config = PacerConfig::for_rtp_profile(Profile::Server);
    let mut core = PacerCore::new(config, PacerClock::rtp(RATE)).unwrap();
    let mut last_ms = 0;
    for k in 0..MINUTES * 60 * 1_000 / FRAME_MS / 10 {
        last_ms = chunk_arrival_ms(k);
        let ts = u32::try_from(k * FRAME_MS * 90).unwrap();
        core.observe(Reading::rtp(
            ts,
            RATE,
            Instant::from_nanos(last_ms * NS_PER_MS),
        ))
        .unwrap();
    }
    let held = core.stats().latency;
    assert!(
        held >= Duration::from_millis(CHUNK_MS - FRAME_MS),
        "held {held:?}"
    );
    let stalled = Instant::from_nanos(last_ms * NS_PER_MS)
        .checked_add(config.max_anchor_offset + Duration::from_secs(1))
        .unwrap();
    let next = MINUTES * 60 * 1_000 / FRAME_MS / 10;
    let release = core
        .observe(Reading::rtp(
            u32::try_from(next * FRAME_MS * 90).unwrap(),
            RATE,
            stalled,
        ))
        .unwrap();
    assert!(
        matches!(release.event(), Some(PacerEvent::Reanchored(_))),
        "{release:?}"
    );
    assert_eq!(
        release.at(),
        stalled.checked_add(held),
        "re-anchored on the held latency"
    );
    assert_eq!(core.stats().latency, held, "the held latency persists");
}

#[test]
fn a_lasting_delay_past_the_offset_cap_reanchors_and_spreads_the_frame_from_the_new_anchor() {
    let delayed_from = 12 * 300 + 1;
    for budget in [None, Some(Duration::ZERO)] {
        let config = PacerConfig::for_rtp_profile(Profile::Server);
        let config = budget.map_or(config, |budget| with_budget(config, budget));
        let delay_ms =
            u64::try_from((config.max_anchor_offset + Duration::from_millis(500)).as_millis())
                .unwrap();
        let run = chunked_rtp_with(config, None, Some((delayed_from, delay_ms)));
        assert!(
            run.reanchors >= 1,
            "budget {budget:?}: the delay re-anchors"
        );
        let index = usize::try_from(delayed_from).unwrap();
        assert!(
            !run.whole_frame_bursts.contains(&index),
            "budget {budget:?}: the re-anchoring frame {index} is spread, not burst"
        );
        assert!(
            !run.late_frames.contains(&index),
            "budget {budget:?}: the re-anchoring frame {index} is not Late"
        );
    }
}

#[test]
fn a_decay_of_the_held_latency_slews_over_the_next_window_without_a_burst() {
    // 25 fps, every frame on time except frames 25..29, which arrive together
    // 185 ms late: the first window needs 185 ms. Five calm windows later
    // the held latency decays by the deadband per window (185, 165, 145,
    // ...), and each decrease is moved onto the anchor linearly over the
    // following window, `total * elapsed / window`.
    const DELAYED: core::ops::Range<u64> = 25..30;
    const PACKETS_PER_FRAME: u32 = 10;
    let config = PacerConfig::for_rtp_profile(Profile::Server)
        .with_latency_decay_windows(SHORT_DECAY_WINDOWS)
        .unwrap();
    let window = u64::try_from(config.drift_rebase_interval.as_nanos()).unwrap();
    let step = u64::try_from(config.drift_rebase_tolerance.as_nanos()).unwrap();
    let frames_per_window = window / (FRAME_MS * NS_PER_MS);
    let held = 185 * NS_PER_MS;
    let mut pacer: RtpSendPacer<u32> =
        RtpSendPacer::new(config, RtpSpreadConfig::for_profile(Profile::Server), RATE).unwrap();
    let start = START_MS * NS_PER_MS;
    let frames = 900u64;
    let arrival = |k: u64| -> u64 {
        if DELAYED.contains(&k) {
            start + DELAYED.start * FRAME_MS * NS_PER_MS + held
        } else {
            start + k * FRAME_MS * NS_PER_MS
        }
    };
    let decay_from = frames_per_window * (1 + u64::from(config.latency_decay_windows));
    let slewed_due = |k: u64| -> u64 {
        let t = arrival(k);
        let mut latency = held;
        let mut correction = decay_from;
        while correction <= k && latency > 0 {
            let total = step.min(latency);
            let elapsed = (t - start - correction * FRAME_MS * NS_PER_MS).min(window);
            latency -= u64::try_from(u128::from(total) * u128::from(elapsed) / u128::from(window))
                .unwrap();
            correction += frames_per_window;
        }
        t + latency
    };
    let mut per_instant = std::collections::BTreeMap::<u64, usize>::new();
    let mut first = vec![None::<u64>; usize::try_from(frames).unwrap()];
    let mut next = 0u64;
    let mut now = 0u64;
    loop {
        let due = (next < frames).then(|| arrival(next));
        let deadline = pacer.next_deadline().map(|d| d.as_nanos());
        let event = match (due, deadline) {
            (Some(a), Some(d)) => a.min(d),
            (Some(a), None) => a,
            (None, Some(d)) => d,
            (None, None) => break,
        };
        now = now.max(event);
        while next < frames && arrival(next) <= now {
            let tag = u32::try_from(next).unwrap();
            let packets = (0..PACKETS_PER_FRAME).map(|i| tag * 1_000 + i).collect();
            let ts = u32::try_from(next * FRAME_MS * 90).unwrap();
            pacer
                .push_frame(packets, ts, Instant::from_nanos(now))
                .unwrap();
            next += 1;
        }
        while let Some(packet) = pacer.poll(Instant::from_nanos(now)) {
            let k = usize::try_from(packet / 1_000).unwrap();
            first[k].get_or_insert(now);
            if u64::from(packet / 1_000) >= frames_per_window * 2 {
                *per_instant.entry(now).or_default() += 1;
            }
        }
    }
    assert_eq!(
        pacer.stats().latency,
        Duration::ZERO,
        "the held latency decayed all the way"
    );
    for k in frames_per_window * 2..frames {
        let released = first[usize::try_from(k).unwrap()].unwrap();
        assert!(
            released >= slewed_due(k),
            "frame {k} left at {released}, before its slewed due {}",
            slewed_due(k)
        );
    }
    let largest = per_instant.values().max().copied().unwrap_or(0);
    assert!(largest <= 2, "{largest} packets left at one instant");
}

/// A deterministic uniform jitter source (64-bit LCG, Knuth's MMIX
/// constants).
struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
    }

    /// Uniform in `[-bound, bound]` nanoseconds.
    fn jitter(&mut self, bound: u64) -> i128 {
        i128::from(self.next() % (2 * bound + 1)) - i128::from(bound)
    }
}

struct Clean {
    late: u64,
    worst_early: i128,
}

/// A perfect sender clock: frame `k` is due at its DTS, arrives uniformly
/// within `jitter` of it (never before the previous frame), and is paced on
/// the shipped RTP preset. Counts Late frames after the first drift window
/// (before it closes no latency can be held, so the first frame's own jitter
/// decides) and the furthest any frame's target sat earlier than its DTS
/// plus the held latency, less the jitter and the deadband.
fn clean_stream(
    hours: u64,
    interval_of: &mut dyn FnMut(u64) -> u64,
    jitter: u64,
    seed: u64,
) -> Clean {
    let config = PacerConfig::for_rtp_profile(Profile::Server);
    let mut pacer: RtpSendPacer<u32> =
        RtpSendPacer::new(config, RtpSpreadConfig::for_profile(Profile::Server), RATE).unwrap();
    let mut rng = Lcg(seed);
    let end = hours * 3_600 * 1_000 * NS_PER_MS;
    let start = i128::from(START_MS * NS_PER_MS);
    let slack =
        i128::from(jitter) + i128::try_from(config.drift_rebase_tolerance.as_nanos()).unwrap();
    let mut ideal = 0u64;
    let mut previous = 0i128;
    let mut clean = Clean {
        late: 0,
        worst_early: 0,
    };
    let mut k = 0u32;
    while ideal < end {
        let arrival = (start + i128::from(ideal) + rng.jitter(jitter)).max(previous);
        previous = arrival;
        let now = Instant::from_nanos(u64::try_from(arrival).unwrap());
        let ts =
            u32::try_from((u128::from(ideal) * 90_000 / 1_000_000_000) % (1u128 << 32)).unwrap();
        pacer.push_frame(vec![k], ts, now).unwrap();
        let warm = u128::from(ideal) >= config.drift_rebase_interval.as_nanos();
        if pacer
            .take_events()
            .iter()
            .any(|event| matches!(event, RtpPacingEvent::Late { .. }))
            && warm
        {
            clean.late += 1;
        }
        if let Some(due) = pacer.next_deadline() {
            let floor = start
                + i128::from(ideal)
                + i128::try_from(pacer.stats().latency.as_nanos()).unwrap()
                - slack;
            clean.worst_early = clean.worst_early.max(floor - i128::from(due.as_nanos()));
        }
        while pacer.poll(Instant::from_nanos(u64::MAX >> 1)).is_some() {}
        ideal += interval_of(u64::from(k));
        k = k.wrapping_add(1);
    }
    clean
}

#[test]
fn a_clean_25_fps_stream_with_5_ms_jitter_is_never_late_over_24_hours() {
    let run = clean_stream(24, &mut |_| FRAME_MS * NS_PER_MS, 5 * NS_PER_MS, 1);
    assert_eq!(run.late, 0, "Late frames over 24 h");
    assert!(
        run.worst_early <= 0,
        "a target sat {} ns before its latency allows",
        run.worst_early
    );
}

#[test]
fn clean_streams_at_other_rates_and_jitters_are_never_late() {
    for (fps, jitter_ms, seed) in [(5u64, 5u64, 2u64), (50, 8, 3), (25, 15, 4)] {
        let run = clean_stream(
            6,
            &mut |_| 1_000 * NS_PER_MS / fps,
            jitter_ms * NS_PER_MS,
            seed,
        );
        assert_eq!(run.late, 0, "{fps} fps ±{jitter_ms} ms: Late frames");
        assert!(
            run.worst_early <= 0,
            "{fps} fps ±{jitter_ms} ms: {} ns early",
            run.worst_early
        );
    }
}

#[test]
fn a_random_variable_frame_rate_stream_is_never_late() {
    let mut rng = Lcg(5);
    let run = clean_stream(
        6,
        &mut |_| (15 + rng.next() % 66) * NS_PER_MS,
        5 * NS_PER_MS,
        6,
    );
    assert_eq!(run.late, 0, "VFR 15-80 ms: Late frames");
    assert!(run.worst_early <= 0, "VFR: {} ns early", run.worst_early);
}

#[test]
fn a_restart_mid_chunk_never_bursts_however_the_send_clock_restarts() {
    let at = 12 * 300 + 5;
    let config = PacerConfig::for_rtp_profile(Profile::Server);
    for restart in [
        Restart::Jump(at),
        Restart::Discontinuity { at, base: Some(0) },
        Restart::Discontinuity { at, base: Some(7) },
        Restart::Discontinuity { at, base: None },
    ] {
        let run = chunked_rtp_with(config, Some(restart), None);
        assert_eq!(run.whole_frame_bursts_after_warm_up, 0, "{restart:?}");
        assert_reanchor_phases(&run, config, at, &format!("{restart:?}"));
    }
}

#[test]
fn a_stale_now_mid_slew_never_reapplies_the_slew() {
    use buffering_runtime::pacer::{PacerClock, PacerCore, Reading};
    let config = PacerConfig::for_rtp_profile(Profile::Server)
        .with_latency_decay_windows(SHORT_DECAY_WINDOWS)
        .unwrap();
    let frames_per_window =
        u64::try_from(config.drift_rebase_interval.as_millis()).unwrap() / FRAME_MS;
    let slew_from = frames_per_window * (1 + u64::from(SHORT_DECAY_WINDOWS));
    let run = |stale: bool| -> Vec<Option<Instant>> {
        let mut core = PacerCore::new(config, PacerClock::rtp(RATE)).unwrap();
        let mut targets = Vec::new();
        for k in 0..slew_from + frames_per_window * 3 {
            let ideal = (START_MS + k * FRAME_MS) * NS_PER_MS;
            let now = if (25..30).contains(&k) {
                (START_MS + 25 * FRAME_MS + 185) * NS_PER_MS
            } else {
                ideal
            };
            if stale && k == slew_from + frames_per_window / 2 {
                let _ = core.observe(Reading::at(Instant::from_nanos(
                    ideal - frames_per_window / 4 * FRAME_MS * NS_PER_MS,
                )));
            }
            let ts = u32::try_from(k * FRAME_MS * 90).unwrap();
            targets.push(
                core.observe(Reading::rtp(ts, RATE, Instant::from_nanos(now)))
                    .unwrap()
                    .at(),
            );
        }
        targets
    };
    let (with_stale, without) = (run(true), run(false));
    let first_difference = with_stale.iter().zip(&without).position(|(a, b)| a != b);
    assert_eq!(first_difference, None, "a stale now changes a target");
}

#[test]
fn the_slew_rate_must_be_positive_and_the_presets_share_it() {
    let config = PacerConfig::for_rtp_profile(Profile::Server);
    assert!(config.with_max_slew_rate(Duration::ZERO).is_err());
    assert_eq!(
        config.max_slew_rate,
        buffering_runtime::pacer::MAX_SLEW_RATE
    );
    assert_eq!(config.max_slew_rate, Duration::from_millis(10));
    assert_eq!(
        PacerConfig::for_profile(Profile::Server).max_slew_rate,
        config.max_slew_rate
    );
}

#[test]
fn a_restart_at_any_chunk_position_settles_within_the_slew_bound() {
    let config = PacerConfig::for_rtp_profile(Profile::Server);
    for base in [12 * 300, 12 * 400] {
        for position in 1..=CHUNK_FRAMES {
            let at = base + position;
            for restart in [
                Restart::Jump(at),
                Restart::Discontinuity { at, base: Some(0) },
                Restart::Discontinuity { at, base: Some(7) },
                Restart::Discontinuity { at, base: None },
            ] {
                let run = chunked_rtp_with(config, Some(restart), None);
                assert_reanchor_phases(&run, config, at, &format!("{restart:?}"));
            }
        }
    }
}

struct Drifting {
    late: usize,
    whole_frame_bursts: usize,
    early: usize,
}

/// A clean 25 fps stream whose frames arrive `ppm` parts per million slower
/// than their DTS advances (a negative `ppm` arrives faster), five packets
/// a frame, paced on the shipped RTP preset with every packet released at
/// its deadline. Counts Late frames after the first drift window, frames
/// whose packets all left at one instant, and packets released before the
/// due time the pacer scheduled for them.
fn drifting_stream(ppm: i64, minutes: u64) -> Drifting {
    const FRAME_PACKETS: u32 = 5;
    const PPM: i128 = 1_000_000;
    let config = PacerConfig::for_rtp_profile(Profile::Server);
    let mut pacer: RtpSendPacer<u32> =
        RtpSendPacer::new(config, RtpSpreadConfig::for_profile(Profile::Server), RATE).unwrap();
    let frames = minutes * 60 * 1_000 / FRAME_MS;
    let arrival = |k: u64| -> u64 {
        let ideal = i128::from(k * FRAME_MS * NS_PER_MS);
        u64::try_from(i128::from(START_MS * NS_PER_MS) + ideal * (PPM + i128::from(ppm)) / PPM)
            .unwrap()
    };
    let warm = arrival(0) + u64::try_from(config.drift_rebase_interval.as_nanos()).unwrap();
    let mut releases: Vec<Vec<u64>> = vec![Vec::new(); usize::try_from(frames).unwrap()];
    let mut run = Drifting {
        late: 0,
        whole_frame_bursts: 0,
        early: 0,
    };
    let mut next = 0u64;
    let mut now = 0u64;
    loop {
        let due = (next < frames).then(|| arrival(next));
        let deadline = pacer.next_deadline().map(|d| d.as_nanos());
        let event = match (due, deadline) {
            (Some(a), Some(d)) => a.min(d),
            (Some(a), None) => a,
            (None, Some(d)) => d,
            (None, None) => break,
        };
        now = now.max(event);
        while next < frames && arrival(next) <= now {
            let tag = u32::try_from(next).unwrap();
            let packets = (0..FRAME_PACKETS).map(|i| tag * 1_000 + i).collect();
            let ts = u32::try_from((next * FRAME_MS * 90) % (1 << 32)).unwrap();
            pacer
                .push_frame(packets, ts, Instant::from_nanos(now))
                .unwrap();
            if now >= warm
                && pacer
                    .take_events()
                    .iter()
                    .any(|event| matches!(event, RtpPacingEvent::Late { .. }))
            {
                run.late += 1;
            }
            next += 1;
        }
        while let Some(due) = pacer.next_deadline().map(|d| d.as_nanos()) {
            let Some(packet) = pacer.poll(Instant::from_nanos(now)) else {
                break;
            };
            if now < due {
                run.early += 1;
            }
            releases[usize::try_from(packet / 1_000).unwrap()].push(now);
        }
    }
    for at in &releases {
        if at.first() == at.last() {
            run.whole_frame_bursts += 1;
        }
    }
    run
}

#[test]
fn a_sender_clock_off_by_up_to_300_ppm_is_never_late_bursty_or_early() {
    for ppm in [50i64, -50, 100, -100, 300, -300] {
        let run = drifting_stream(ppm, 30);
        assert_eq!(run.late, 0, "{ppm} ppm: Late frames");
        assert_eq!(run.whole_frame_bursts, 0, "{ppm} ppm: whole-frame bursts");
        assert_eq!(
            run.early, 0,
            "{ppm} ppm: packets released before their due time"
        );
    }
}

#[test]
fn a_late_threshold_within_the_drift_deadband_is_refused() {
    let core = PacerConfig::for_rtp_profile(Profile::Server);
    let spread = RtpSpreadConfig::for_profile(Profile::Server);
    assert!(spread.late_threshold > core.drift_rebase_tolerance);
    assert_eq!(spread.late_threshold, Duration::from_millis(25));
    let within = spread
        .with_late_threshold(core.drift_rebase_tolerance)
        .unwrap();
    assert_eq!(
        RtpSendPacer::<u32>::new(core, within, RATE).err(),
        Some(buffering_runtime::Error::InvalidConfig(
            buffering_runtime::ConfigField::RtpLateThreshold
        ))
    );
}

#[test]
fn late_means_a_lag_beyond_the_late_threshold() {
    let threshold = RtpSpreadConfig::for_profile(Profile::Server).late_threshold;
    let one_micro = Duration::from_micros(1);
    for (lag, late) in [
        (threshold - one_micro, false),
        (threshold + one_micro, true),
    ] {
        let mut pacer: RtpSendPacer<u32> = RtpSendPacer::new(
            PacerConfig::for_rtp_profile(Profile::Server),
            RtpSpreadConfig::for_profile(Profile::Server),
            RATE,
        )
        .unwrap();
        let start = Instant::from_nanos(START_MS * NS_PER_MS);
        pacer.push_frame(vec![0], 0, start).unwrap();
        let _ = pacer.take_events();
        let due = start.checked_add(Duration::from_millis(FRAME_MS)).unwrap();
        pacer
            .push_frame(
                vec![1],
                u32::try_from(FRAME_MS * 90).unwrap(),
                due.checked_add(lag).unwrap(),
            )
            .unwrap();
        let reported = pacer
            .take_events()
            .iter()
            .any(|event| matches!(event, RtpPacingEvent::Late { .. }));
        assert_eq!(reported, late, "a lag of {lag:?}");
    }
}

/// Clean 25 fps, ten packets a frame. Frame 0 arrives `lateness` late and
/// anchors the stream; frames 1 to 4 never arrive (a DTS gap), so every
/// later frame arrives on time and `lateness` ahead of its target, a spread
/// of zero: the first window starts an earlier drift slew with no latency
/// rise. A source restart at frame `at` is a send clock jump beyond the step
/// limit, or (the control) a flagged discontinuity. Returns the release
/// instants of every packet from frame `FIRST_ON_TIME` on, in order.
fn slewing_restart(budget: Duration, lateness: Duration, at: u64, jump: bool) -> Vec<u64> {
    const FRAME_PACKETS: u32 = 10;
    let config = with_budget(PacerConfig::for_rtp_profile(Profile::Server), budget);
    let mut pacer: RtpSendPacer<u32> =
        RtpSendPacer::new(config, RtpSpreadConfig::for_profile(Profile::Server), RATE).unwrap();
    let frames = at + 600;
    let late = u64::try_from(lateness.as_nanos()).unwrap();
    let arrival = |k: u64| -> u64 {
        let ideal = (START_MS + k * FRAME_MS) * NS_PER_MS;
        if k == 0 { ideal + late } else { ideal }
    };
    let mut released = Vec::new();
    let mut next = 0u64;
    let mut now = 0u64;
    loop {
        let due = (next < frames).then(|| arrival(next));
        let deadline = pacer.next_deadline().map(|d| d.as_nanos());
        let event = match (due, deadline) {
            (Some(a), Some(d)) => a.min(d),
            (Some(a), None) => a,
            (None, Some(d)) => d,
            (None, None) => break,
        };
        now = now.max(event);
        while next < frames && arrival(next) <= now {
            if next == 1 {
                next = FIRST_ON_TIME;
                continue;
            }
            if next == at && !jump {
                pacer.on_discontinuity();
            }
            let restarted = if next >= at { RESTART_JUMP_TICKS } else { 0 };
            let ts = u32::try_from(next * FRAME_MS * 90 + restarted).unwrap();
            let tag = u32::try_from(next).unwrap();
            pacer
                .push_frame(
                    (0..FRAME_PACKETS).map(|i| tag * 1_000 + i).collect(),
                    ts,
                    Instant::from_nanos(now),
                )
                .unwrap();
            next += 1;
        }
        while let Some(packet) = pacer.poll(Instant::from_nanos(now)) {
            if u64::from(packet / 1_000) >= FIRST_ON_TIME {
                released.push(now);
            }
        }
    }
    released
}

/// The first frame after the DTS gap of [`slewing_restart`].
const FIRST_ON_TIME: u64 = 5;

#[test]
fn a_send_clock_jump_during_a_drift_slew_reanchors_as_cleanly_as_a_discontinuity() {
    for budget in [Duration::from_millis(100), Duration::from_millis(500)] {
        for lateness_ms in [150u64, 170, 190] {
            for at in [3_000 / FRAME_MS, 12_000 / FRAME_MS] {
                let lateness = Duration::from_millis(lateness_ms);
                let jumped = slewing_restart(budget, lateness, at, true);
                let control = slewing_restart(budget, lateness, at, false);
                let what =
                    format!("budget {budget:?}, frame 0 {lateness_ms} ms late, jump at {at}");
                let largest = jumped
                    .windows(2)
                    .map(|pair| pair[1] - pair[0])
                    .max()
                    .unwrap_or(0);
                assert!(
                    largest <= FRAME_MS * NS_PER_MS,
                    "{what}: a {largest} ns hole"
                );
                assert_eq!(
                    jumped, control,
                    "{what}: the jump releases unlike the discontinuity"
                );
            }
        }
    }
}
