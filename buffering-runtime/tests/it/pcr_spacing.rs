//! PCRs further apart than `jitter.discontinuity`, delivered in bursts (#5245):
//! their spacing is no jump, and a jump among them is still one.
use broadcast_common::clock33::Clock27;
use broadcast_core::Profile;
use broadcast_core::stage::Instant;
use buffering_runtime::{
    BufferController, ControllerConfig, DeliveryJitter, JitterConfig, SampleOutcome, State,
};

const TICKS_PER_MS: u64 = 27_000;

fn pos(ms: u64) -> Clock27 {
    Clock27::from_27mhz(ms * TICKS_PER_MS).expect("on the clock")
}

fn outcomes(samples: &[(u64, u64)]) -> Vec<SampleOutcome> {
    let mut j = DeliveryJitter::new(JitterConfig::for_profile(Profile::Server)).expect("valid");
    samples
        .iter()
        .map(|(at, media)| j.on_chunk(Instant::from_millis(*at), pos(*media), 0))
        .collect()
}

const OK: SampleOutcome = SampleOutcome::Accepted;
const JUMP: SampleOutcome = SampleOutcome::Discontinuity;

#[test]
fn segments_with_a_pcr_every_two_seconds_play() {
    for segment in [4_000, 6_000] {
        let config = ControllerConfig::for_profile(Profile::Server);
        let mut c = BufferController::new(config, None).expect("valid");
        for t in (0..60_000).step_by(40) {
            if t > 0 && t % segment == 0 {
                for media in (t - segment..t).step_by(40) {
                    c.on_chunk(
                        Instant::from_millis(t),
                        1316,
                        (media % 2_000 == 0).then(|| pos(media)),
                    );
                    c.on_media(Instant::from_millis(t), pos(media + 740));
                }
            }
            c.on_tick(Instant::from_millis(t), None);
        }
        assert_eq!(c.state(), State::Playing, "{segment} ms");
        assert!(
            c.stats().discontinuities <= 2,
            "{segment} ms: only to learn"
        );
    }
}

#[test]
fn the_spacing_is_learnt_from_two_steps() {
    let burst = [(0, 0), (0, 2_000), (4_000, 4_000), (4_000, 6_000)];
    assert_eq!(outcomes(&burst), [OK, JUMP, OK, OK]);
}

#[test]
fn a_jump_is_not_a_spacing() {
    let dense = [(0, 0), (40, 40), (80, 80), (120, 9_000), (160, 25_000)];
    assert_eq!(outcomes(&dense), [OK, OK, OK, JUMP, JUMP], "twice in a row");
    let sparse = [
        (0, 0),
        (2_000, 2_000),
        (4_000, 4_000),
        (6_000, 9_000),
        (8_000, 11_000),
        (10_000, 9_000),
    ];
    assert_eq!(outcomes(&sparse), [OK, OK, OK, JUMP, OK, JUMP]);
}

#[test]
fn steps_back_are_not_a_spacing() {
    let samples = [(0, 30_000), (40, 21_000), (80, 12_000), (120, 24_000)];
    assert_eq!(outcomes(&samples), [OK, JUMP, JUMP, JUMP]);
}

#[test]
fn a_dense_clock_keeps_the_configured_limit() {
    let at_limit = [(0, 0), (500, 500), (1_000, 1_000), (1_000, 2_000)];
    assert_eq!(outcomes(&at_limit), [OK; 4]);
    let over = [(0, 0), (500, 500), (1_000, 1_000), (1_000, 2_001)];
    assert_eq!(outcomes(&over), [OK, OK, OK, JUMP]);
}

#[test]
fn a_new_channel_learns_its_spacing_again() {
    let mut j = DeliveryJitter::new(JitterConfig::for_profile(Profile::Server)).expect("valid");
    let feed = |j: &mut DeliveryJitter, at: u64, media: u64| {
        j.on_chunk(Instant::from_millis(at), pos(media), 0)
    };
    for t in [0, 2_000, 4_000] {
        feed(&mut j, t, t);
    }
    j.reset();
    assert_eq!(feed(&mut j, 6_000, 6_000), OK);
    assert_eq!(feed(&mut j, 6_000, 8_000), JUMP);
}
