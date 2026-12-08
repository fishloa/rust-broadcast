//! Per-track delivery granularity and starvation escalation.
//!
//! Field shape (Apple TV, rai-3): MP2 audio arrives in ~0.31 s bursts while
//! chunks keep arriving every <= 0.1 s with a low PDV; video is steady. With
//! the 300 ms floor target the audio track starved between bursts, every
//! ~10 s, because nothing ever raised the target: the PDV was low and a stall
//! only fed the stall memory through the PDV.
//!
//! Synthetic, 10 ms driver steps: a PCR chunk every 20 ms (PDV 0), video end
//! `t + 0.9 s` every 40 ms, audio end advancing in `burst_us` steps every
//! `burst_us`. Each scenario is mutation-checked (see the comments).

fn as_instant(span: Duration) -> Instant {
    Instant::from_nanos(span.as_nanos().try_into().unwrap_or(u64::MAX))
}

const fn dur(us: u64) -> Duration {
    Duration::from_micros(us)
}
use broadcast_common::clock33::Clock27;
use broadcast_common::clock33::PCR_WRAP_27MHZ;
use broadcast_common::clock33::{PCR_EXT_MODULUS, PCR_HZ};
use broadcast_core::stage::Instant;
use buffering_runtime::{
    BufferController, ConfigField, ControllerConfig, Error, Event, PolicyConfig, State,
};
use core::time::Duration;

const AUDIO: u32 = 1;
const VIDEO: u32 = 2;
const TICKS_PER_US: u64 = PCR_HZ / 1_000_000;
/// A reduced 27 MHz tick count as a validated clock position.
const fn clock27(ticks: u64) -> Clock27 {
    match Clock27::from_parts(ticks / PCR_EXT_MODULUS, (ticks % PCR_EXT_MODULUS) as u16) {
        Ok(c) => c,
        Err(_) => unreachable!(),
    }
}

const BASE: Clock27 = clock27(PCR_WRAP_27MHZ - 5 * 27_000_000);
const STEP_US: u64 = 10_000;

fn at(offset_us: u64) -> Clock27 {
    Clock27::from_27mhz((BASE.ticks() + offset_us * TICKS_PER_US) % PCR_WRAP_27MHZ)
        .expect("a reduced count is on the clock")
}

const fn us(v: u64) -> Duration {
    dur(v)
}

/// The rai-3 config: start at the 300 ms floor so the cadence starves it.
fn cfg() -> ControllerConfig {
    cfg_with(|_| {})
}

fn cfg_with(f: impl FnOnce(&mut PolicyConfig)) -> ControllerConfig {
    let d = crate::support::controller_config();
    let mut p = PolicyConfig::for_profile(broadcast_core::Profile::Server);
    p.initial = p.min;
    f(&mut p);
    ControllerConfig::for_profile(broadcast_core::Profile::Headend)
        .with_jitter(d.jitter)
        .with_policy(p)
        .with_starve_threshold(d.starve_threshold)
        .with_nodata_after(d.nodata_after)
        .with_event_queue_cap(16)
        .with_max_tracks(16)
}

struct Sim {
    c: BufferController,
    t: u64,
    clock: Clock27,
    running: bool,
    t_set: u64,
    log: Vec<(u64, Event)>,
    /// Audio burst size; 0 = steady 20 ms steps.
    burst_us: u64,
    audio_us: u64,
    next_burst: u64,
    /// Arrival period of the bursts (defaults to the burst size).
    period_us: u64,
}

impl Sim {
    fn new(cfg: ControllerConfig, burst_us: u64) -> Self {
        let mut c = BufferController::new(cfg, None).unwrap();
        let t = 1_000_000;
        c.on_chunk(as_instant(us(t)), 1000, Some(at(0)));
        c.on_track_media(as_instant(us(t)), AUDIO, at(0));
        c.on_track_media(as_instant(us(t)), VIDEO, at(0));
        Self {
            c,
            t,
            clock: at(0),
            running: false,
            t_set: 0,
            log: vec![],
            burst_us,
            audio_us: 0,
            next_burst: t + burst_us,
            period_us: burst_us,
        }
    }
    fn pos(&self) -> Clock27 {
        if self.running {
            Clock27::from_27mhz(
                (self.clock.ticks() + (self.t - self.t_set) * TICKS_PER_US) % PCR_WRAP_27MHZ,
            )
            .expect("a reduced count is on the clock")
        } else {
            self.clock
        }
    }
    fn drain(&mut self) {
        while let Some(e) = self.c.poll_event() {
            match e {
                Event::StartPlaying { media_27mhz, .. } | Event::Resume { media_27mhz, .. } => {
                    self.clock = media_27mhz;
                    self.t_set = self.t;
                    self.running = true;
                }
                Event::Pause { hold_at_27mhz, .. } => {
                    self.clock = hold_at_27mhz;
                    self.running = false;
                }
                _ => {}
            }
            self.log.push((self.t, e));
        }
    }
    fn step(&mut self) {
        self.t += STEP_US;
        let rel = self.t - 1_000_000;
        if rel.is_multiple_of(20_000) {
            self.c.on_chunk(as_instant(us(self.t)), 1000, Some(at(rel)));
        }
        if rel.is_multiple_of(40_000) {
            self.c
                .on_track_media(as_instant(us(self.t)), VIDEO, at(rel + 900_000));
        }
        if self.burst_us == 0 {
            if rel.is_multiple_of(20_000) {
                self.c
                    .on_track_media(as_instant(us(self.t)), AUDIO, at(rel));
            }
        } else if self.t >= self.next_burst {
            self.next_burst += self.period_us;
            self.audio_us += self.burst_us;
            self.c
                .on_track_media(as_instant(us(self.t)), AUDIO, at(self.audio_us));
        }
        let p = Some(self.pos());
        self.c.on_tick(as_instant(us(self.t)), p);
        self.drain();
    }
    fn run(&mut self, dur_us: u64) {
        let end = self.t + dur_us;
        while self.t < end {
            self.step();
        }
    }
    fn pauses(&self) -> Vec<u64> {
        self.log
            .iter()
            .filter_map(|(t, e)| matches!(e, Event::Pause { .. }).then_some(*t))
            .collect()
    }
    fn target(&self) -> Duration {
        self.c.target()
    }
}

/// The ~0.31 s audio-burst shape with the floor ON: the first bursts teach
/// the step, the target rises to step + margin BEFORE start, and nothing ever
/// stalls. Mutation: dropping the floor from `need` (stalls every cycle).
#[test]
fn rai3_burst_audio_floor_prevents_every_stall() {
    let mut s = Sim::new(cfg(), 310_000);
    s.run(60_000_000);
    assert!(s.pauses().len() <= 1, "pauses {:?}", s.pauses());
    let margin = cfg().policy.margin;
    assert!(
        s.target() >= dur(310_000) + margin,
        "target {:?}",
        s.target()
    );
    let late: Vec<_> = s.pauses().into_iter().filter(|t| *t > 6_000_000).collect();
    assert!(late.is_empty(), "recurrence {late:?}");
    assert_eq!(s.c.state(), State::Playing);
    assert_eq!(s.c.stats().stalls as usize, s.pauses().len());
}

/// Escalation alone (floor OFF): the first DataArriving starvation is charged
/// to the stall memory, the target and resume bar ratchet, and the cadence
/// no longer starves. Mutation: remove `note_starvation` and the stalls
/// recur every burst with the target stuck at 300 ms.
#[test]
fn escalation_alone_ratchets_after_one_data_arriving_stall() {
    let mut s = Sim::new(cfg().with_track_granularity(false), 310_000);
    s.run(60_000_000);
    let p = s.pauses();
    assert_eq!(p.len(), 1, "exactly one stall then none: {p:?}");
    assert!(s.target() > us(300_000), "target {:?}", s.target());
    // the Pause carried the post-charge resume bar (1.25 x the failed target)
    let resume = s.log.iter().find_map(|(_, e)| match e {
        Event::Pause { resume_target, .. } => Some(*resume_target),
        _ => None,
    });
    assert_eq!(resume, Some(us(375_000)));
    assert!(s.c.stats().est.stall_peak >= us(300_000));
}

/// Repeated stalls keep ratcheting (a cadence one step cannot cover), each
/// charged to the memory, bounded by the hard cap.
#[test]
fn escalation_ratchets_repeatedly_and_stays_under_the_cap() {
    let mut s = Sim::new(
        cfg_with(|p| p.max = us(1_000_000)).with_track_granularity(false),
        900_000,
    );
    // 900 ms of media every 920 ms: starves on every cycle until the
    // ratcheted resume bar covers the deficit
    s.period_us = 920_000;
    s.run(120_000_000);
    assert!(s.pauses().len() >= 2, "{:?}", s.pauses());
    assert!(s.target() <= us(1_000_000));
    let targets: Vec<Duration> = s
        .log
        .iter()
        .filter_map(|(_, e)| match e {
            Event::TargetChanged { new, .. } => Some(*new),
            _ => None,
        })
        .collect();
    assert!(targets.windows(2).any(|w| w[1] > w[0]), "{targets:?}");
}

/// The granularity decays back once the bursts stop: held for the hold, then
/// linear decay, then the 100 ms/s slew brings the target to the floor.
/// Mutation: never decaying the memory (target stays raised forever).
#[test]
fn granularity_decays_back_after_the_bursts_stop() {
    let mut s = Sim::new(cfg(), 310_000);
    s.run(20_000_000);
    assert!(s.target() >= us(410_000));
    s.burst_us = 0; // audio now steady 20 ms
    s.run(10_000_000);
    assert!(s.target() >= us(410_000), "held during the hold");
    s.run(80_000_000); // hold 30 s + decay 30 s + slew
    assert_eq!(s.target(), cfg().policy.min);
}

/// `max` is a hard cap whatever the cadence.
#[test]
fn max_us_cap_still_wins() {
    let mut s = Sim::new(cfg_with(|p| p.max = us(700_000)), 800_000);
    let mut at_cap = false;
    for _ in 0..3_000 {
        s.step();
        assert!(s.c.target() <= us(700_000));
        at_cap |= s.c.target() == us(700_000);
    }
    assert!(at_cap, "the floor should have driven the target to the cap");
    assert!(
        s.log
            .iter()
            .any(|(_, e)| matches!(e, Event::OverMax { .. }))
    );
}

/// Steady fine-grained tracks: identical to the floor switched off.
#[test]
fn steady_tracks_are_unchanged_by_the_floor() {
    let mut on = Sim::new(crate::support::controller_config(), 0);
    let mut off = Sim::new(
        crate::support::controller_config().with_track_granularity(false),
        0,
    );
    on.run(40_000_000);
    off.run(40_000_000);
    assert_eq!(on.log, off.log);
    assert!(on.pauses().is_empty());
    assert_eq!(on.c.target(), us(300_000));
    assert_eq!(off.c.target(), us(300_000));
}

/// A global data gap is PDV, not granularity: the catch-up step after a
/// 1.2 s silence must not raise the floor, while the same step with chunks
/// flowing is a cadence. Mutation: dropping the gap check lifts the first
/// target to 1.3 s.
#[test]
fn a_global_data_gap_is_not_delivery_granularity() {
    let mut c = BufferController::new(crate::support::controller_config(), None).unwrap();
    let mut t = 1_000_000u64;
    let mut rel = 0u64;
    c.on_chunk(as_instant(us(t)), 1, Some(at(0)));
    c.on_track_media(as_instant(us(t)), AUDIO, at(0));
    for _ in 0..200 {
        t += 20_000;
        rel += 20_000;
        c.on_chunk(as_instant(us(t)), 1, Some(at(rel)));
        c.on_track_media(as_instant(us(t)), AUDIO, at(rel));
    }
    assert_eq!(c.target(), us(300_000));
    t += 1_200_000;
    rel += 1_200_000;
    c.on_chunk(as_instant(us(t)), 1, Some(at(rel)));
    c.on_track_media(as_instant(us(t)), AUDIO, at(rel));
    assert!(c.target() < us(1_000_000), "target {:?}", c.target());

    let mut c2 = BufferController::new(crate::support::controller_config(), None).unwrap();
    let mut t2 = 1_000_000u64;
    c2.on_chunk(as_instant(us(t2)), 1, Some(at(0)));
    c2.on_track_media(as_instant(us(t2)), AUDIO, at(0));
    for i in 1..=12u64 {
        t2 += 100_000;
        c2.on_chunk(as_instant(us(t2)), 1, Some(at(i * 100_000)));
    }
    c2.on_track_media(as_instant(us(t2)), AUDIO, at(1_200_000));
    // the delivery is folded in at the chunk boundary that ends it
    c2.on_chunk(as_instant(us(t2)), 1, Some(at(1_200_000)));
    assert!(c2.target() >= us(1_300_000), "target {:?}", c2.target());
}

/// A forward jump far beyond the arrival interval is not granularity.
/// Mutation: dropping the `max_excess` check.
#[test]
fn a_forward_jump_is_not_delivery_granularity() {
    let mut c = BufferController::new(crate::support::controller_config(), None).unwrap();
    let mut t = 1_000_000u64;
    c.on_chunk(as_instant(us(t)), 1, Some(at(0)));
    c.on_track_media(as_instant(us(t)), AUDIO, at(0));
    for i in 1..=10u64 {
        t += 20_000;
        c.on_chunk(as_instant(us(t)), 1, Some(at(i * 20_000)));
        c.on_track_media(as_instant(us(t)), AUDIO, at(i * 20_000));
    }
    t += 20_000;
    c.on_chunk(as_instant(us(t)), 1, Some(at(220_000)));
    c.on_track_media(as_instant(us(t)), AUDIO, at(220_000 + 2_500_000));
    assert_eq!(c.target(), us(300_000));
}

/// The config knobs validate.
#[test]
fn granularity_config_validates() {
    let base = crate::support::controller_config();
    assert!(base.track_granularity);
    assert_eq!(base.granularity_hold, us(30_000_000));
    assert_eq!(base.granularity_decay, us(30_000_000));
    assert_eq!(
        base.with_granularity_memory(us(1), us(0)),
        Err(Error::InvalidConfig(ConfigField::GranularityDecay))
    );
    assert!(base.with_granularity_memory(us(0), us(1)).is_ok());
}
