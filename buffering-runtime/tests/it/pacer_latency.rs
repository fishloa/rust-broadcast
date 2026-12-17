//! The latency budget of the shared pacing core (#5017/#5019): a chunked
//! producer that delivers a chunk of media at once every chunk period is
//! paced smoothly when the caller's budget covers the chunk, and at the live
//! edge (bursting each chunk's early part) when the budget is zero.

use core::time::Duration;

use broadcast_common::clock33::{Clock27, PCR_HZ};
use broadcast_core::Profile;
use broadcast_core::stage::Instant;
use buffering_runtime::pacer::{
    PacerConfig, PcrPacer, RtpPacingEvent, RtpSendPacer, RtpSpreadConfig,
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

struct RtpRun {
    first_release: Vec<u64>,
    late_frames: Vec<usize>,
    whole_frame_bursts: Vec<usize>,
    reanchors: u64,
    whole_frame_bursts_after_warm_up: usize,
    late_after_warm_up: usize,
    worst_added_latency: u64,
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
    restart: Option<u64>,
    delay: Option<(u64, u64)>,
) -> RtpRun {
    let mut pacer: RtpSendPacer<u32> =
        RtpSendPacer::new(config, RtpSpreadConfig::for_profile(Profile::Server)).unwrap();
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
            let jump = if restart.is_some_and(|at| next as u64 >= at) {
                RESTART_JUMP_TICKS
            } else {
                0
            };
            let send_ts = u32::try_from(next as u64 * FRAME_MS * 90 + jump).unwrap();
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
    use buffering_runtime::pacer::{PacerCore, Reading, Rtp};
    let config = PacerConfig::for_rtp_profile(Profile::Server)
        .with_latency_decay_windows(SHORT_DECAY_WINDOWS)
        .unwrap();
    let window_ms = u64::try_from(config.drift_rebase_interval.as_millis()).unwrap();
    let tolerance = config.drift_rebase_tolerance;
    let mut core = PacerCore::<Rtp<90_000>>::new(config).unwrap();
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
        core.observe(Reading::rtp(ts, 90_000, now)).unwrap();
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
    let restart = 12 * 400;
    let config = PacerConfig::for_rtp_profile(Profile::Server);
    let run = chunked_rtp_with(config, Some(restart), None);
    assert_eq!(run.reanchors, 1, "the restart re-anchors once");
    let after: Vec<usize> = run
        .whole_frame_bursts
        .iter()
        .copied()
        .filter(|index| *index as u64 >= restart)
        .collect();
    assert_eq!(after, Vec::<usize>::new(), "no burst after the re-anchor");
}

#[test]
fn an_offset_cap_reanchor_lands_on_the_held_latency() {
    use buffering_runtime::pacer::{PacerCore, PacerEvent, Reading, Rtp};
    let config = PacerConfig::for_rtp_profile(Profile::Server);
    let mut core = PacerCore::<Rtp<90_000>>::new(config).unwrap();
    let mut last_ms = 0;
    for k in 0..MINUTES * 60 * 1_000 / FRAME_MS / 10 {
        last_ms = chunk_arrival_ms(k);
        let ts = u32::try_from(k * FRAME_MS * 90).unwrap();
        core.observe(Reading::rtp(
            ts,
            90_000,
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
            90_000,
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
        RtpSendPacer::new(config, RtpSpreadConfig::for_profile(Profile::Server)).unwrap();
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
