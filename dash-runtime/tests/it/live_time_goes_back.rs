//! A live presentation whose media time goes back within its Period, or whose Period `@id` is
//! used again (#5258): it is followed within `DashConfig::max_doubt` with one discontinuity, and
//! an older copy of the MPD is not.
//!
//! **Spec:** ISO/IEC 23009-1:2026 5.4.1 (`Period@id` and `Period@start` across MPD updates) and
//! 5.3.9.6.1 (`S@t`).

use crate::common;

use common::scenario::AST_US;
use common::synth::MPD_URL;
use common::world::{MICROS, Sim, World};
use dash_runtime::client::Output;
use test_harness::dash::goes_back::{Change, Fault, GoesBack, SEGMENT_US, Served};

const JOINED: i64 = 300;
const CHANGED: i64 = JOINED + 20;
const WINDOWS: [i64; 3] = [4, 30, 200];

fn bound_s() -> i64 {
    i64::try_from(test_harness::dash::dash_config().max_doubt.as_secs()).expect("small")
}

fn origin(window: i64, change: Change) -> GoesBack {
    GoesBack::new(AST_US, window, CHANGED, change)
}

fn join(origin: GoesBack, segment: i64) -> (Sim, Served) {
    let served = origin.served.clone();
    let world = World::new(AST_US + segment * SEGMENT_US + 120_000);
    let sim = Sim::new(
        MPD_URL,
        test_harness::dash::dash_config(),
        test_harness::dash::pull_limits(),
        world,
        Box::new(origin),
    );
    (sim, served)
}

fn discontinuities(sim: &Sim) -> usize {
    sim.count(|o| matches!(o, Output::Discontinuity))
}

/// The longest time without a new segment, in seconds, over the next `seconds`.
fn longest_stall(sim: &mut Sim, served: &Served, seconds: i64) -> i64 {
    let (mut longest, mut waited, mut seen) = (0, 0, served.borrow().len());
    for _ in 0..seconds {
        sim.run_for(MICROS as u64);
        let now = served.borrow().len();
        waited = if now > seen { 0 } else { waited + 1 };
        longest = longest.max(waited);
        seen = now;
    }
    longest
}

fn assert_played_once_in_order(served: &Served, label: &str) {
    for audio in [false, true] {
        let played: Vec<i64> = served
            .borrow()
            .iter()
            .filter(|(a, _)| *a == audio)
            .map(|(_, segment)| *segment)
            .collect();
        assert!(
            played.windows(2).all(|w| w[0] < w[1]),
            "{label}: {played:?}"
        );
    }
}

fn last_played(served: &Served) -> i64 {
    served
        .borrow()
        .iter()
        .map(|(_, segment)| *segment)
        .max()
        .expect("a segment")
}

fn assert_at_the_edge(sim: &Sim, served: &Served, label: &str) {
    let complete = (sim.world.true_utc() - AST_US) / SEGMENT_US;
    let last = last_played(served);
    assert!(complete - last <= 5, "{label}: {last} of {complete}");
}

#[test]
fn a_timeline_that_goes_back_is_followed_within_the_bound() {
    for window in WINDOWS {
        for segments in [40, 100, CHANGED] {
            for listed in [false, true] {
                if segments == 40 && !listed && window > segments {
                    continue;
                }
                let label = format!("window {window}, back {segments}, listed {listed}");
                let (mut sim, served) =
                    join(origin(window, Change::Back { segments, listed }), JOINED);
                let stall = longest_stall(&mut sim, &served, 400);
                println!("{label}: {stall} s without a segment");
                let most = if listed { 20 } else { bound_s() + 10 };
                assert!(stall <= most, "{label}: {stall} s");
                assert_eq!(discontinuities(&sim), 1, "{label}");
                assert_played_once_in_order(&served, &label);
                assert_at_the_edge(&sim, &served, &label);
                assert!(sim.fatal().is_none(), "{label}: {:?}", sim.fatal());
            }
        }
    }
}

/// The media time is past the step again before the client sees it twice.
#[test]
fn a_short_step_back_is_one_discontinuity() {
    for segments in 1..=6 {
        let label = format!("back {segments}");
        let change = Change::Back {
            segments,
            listed: true,
        };
        let (mut sim, served) = join(origin(60, change), JOINED);
        let stall = longest_stall(&mut sim, &served, 200);
        assert!(stall <= 8, "{label}: {stall} s");
        assert_eq!(discontinuities(&sim), 1, "{label}");
        assert_played_once_in_order(&served, &label);
        assert_at_the_edge(&sim, &served, &label);
    }
}

#[test]
fn a_client_that_joins_after_the_time_went_back_plays() {
    for window in WINDOWS {
        for listed in [false, true] {
            let label = format!("window {window}, listed {listed}");
            let change = Change::Back {
                segments: 250,
                listed,
            };
            let (mut sim, served) = join(origin(window, change), CHANGED + 2);
            sim.run_for((bound_s() + 60) as u64 * MICROS as u64);
            assert!(!served.borrow().is_empty(), "{label}: nothing played");
            assert_played_once_in_order(&served, &label);
            assert_at_the_edge(&sim, &served, &label);
        }
    }
}

#[test]
fn a_timeline_that_returns_to_the_old_time_is_followed_too() {
    for listed in [false, true] {
        let label = format!("listed {listed}");
        let change = Change::Back {
            segments: 250,
            listed,
        };
        let mut packager = origin(30, change);
        packager.returns_at = CHANGED + 100;
        let (mut sim, served) = join(packager, JOINED);
        let stall = longest_stall(&mut sim, &served, 700);
        println!("{label}: {stall} s without a segment");
        assert!(stall <= bound_s() + 10, "{label}: {stall} s");
        assert_played_once_in_order(&served, &label);
        assert_at_the_edge(&sim, &served, &label);
    }
}

#[test]
fn a_period_id_used_again_plays_on() {
    for change in [Change::SamePeriodId, Change::TwoPeriodsOfOneId] {
        for window in WINDOWS {
            let label = format!("{change:?}, window {window}");
            let (mut sim, served) = join(origin(window, change), JOINED);
            let stall = longest_stall(&mut sim, &served, 300);
            println!("{label}: {stall} s without a segment");
            assert!(stall <= 10, "{label}: {stall} s");
            assert!(sim.errors.is_empty(), "{label}: {:?}", sim.errors);
            assert_eq!(discontinuities(&sim), 1, "{label}");
            assert_played_once_in_order(&served, &label);
            assert_at_the_edge(&sim, &served, &label);
        }
    }
}

#[test]
fn an_older_copy_of_the_mpd_is_not_followed() {
    for window in [30, 200] {
        for behind in [
            vec![0, 3],
            vec![0, 9, 9],
            vec![1, 4, 20],
            vec![0, 50],
            vec![25],
        ] {
            for stamped in [false, true] {
                for only_copies_from in [i64::MAX, CHANGED] {
                    let kept_in_the_window = behind.iter().all(|b| *b < window);
                    if only_copies_from == CHANGED && !kept_in_the_window {
                        continue;
                    }
                    let label = format!(
                        "window {window}, behind {behind:?}, stamped {stamped}, only copies {only_copies_from}"
                    );
                    let mut packager = origin(window, Change::None);
                    packager.behind = behind.clone();
                    packager.stamped = stamped;
                    packager.only_copies = only_copies_from..i64::MAX;
                    let (mut sim, served) = join(packager, JOINED);
                    sim.run_for(400 * MICROS as u64);
                    assert_eq!(discontinuities(&sim), 0, "{label}");
                    assert_played_once_in_order(&served, &label);
                    let complete = (sim.world.true_utc() - AST_US) / SEGMENT_US;
                    assert!(complete - last_played(&served) <= 60, "{label}");
                }
            }
        }
    }
}

/// The only edge that answers is further behind than the bound; then the others are back.
#[test]
fn after_a_copy_was_followed_the_newer_mpd_is_played_at_once() {
    let mut packager = origin(200, Change::None);
    packager.behind = vec![0, 70];
    packager.stamped = true;
    packager.only_copies = CHANGED..CHANGED + 90;
    let (mut sim, served) = join(packager, JOINED);
    sim.run_for(110 * SEGMENT_US as u64);
    assert_eq!(discontinuities(&sim), 1, "the copy was followed");
    let stall = longest_stall(&mut sim, &served, 60);
    assert!(stall <= 10, "{stall} s");
    assert_at_the_edge(&sim, &served, "back");
}

#[test]
fn a_copy_that_never_changes_is_not_followed() {
    for (behind, only_copies) in [
        (vec![0], false),
        (vec![5], false),
        (vec![0, 0, 40], false),
        (vec![0, 9], true),
    ] {
        let label = format!("behind {behind:?}, only copies {only_copies}");
        let mut packager = origin(30, Change::None);
        packager.behind = behind;
        if only_copies {
            packager.only_copies = CHANGED..i64::MAX;
        }
        packager.stamped = true;
        packager.frozen_from = CHANGED;
        let (mut sim, served) = join(packager, JOINED);
        sim.run_for(900 * MICROS as u64);
        assert_eq!(discontinuities(&sim), 0, "{label}");
        assert_played_once_in_order(&served, &label);
    }
}

/// The edges are not all at the restart yet: some still answer with the MPD before it.
#[test]
fn a_restart_behind_edges_that_lag_is_followed_once() {
    for listed in [false, true] {
        for behind in [vec![0, 2], vec![0, 4, 9], vec![1, 3]] {
            for stamped in [false, true] {
                let label = format!("listed {listed}, behind {behind:?}, stamped {stamped}");
                let mut packager = origin(
                    30,
                    Change::Back {
                        segments: 250,
                        listed,
                    },
                );
                packager.behind = behind.clone();
                packager.stamped = stamped;
                let (mut sim, served) = join(packager, JOINED);
                let stall = longest_stall(&mut sim, &served, 500);
                println!("{label}: {stall} s without a segment");
                assert!(stall <= bound_s() + 20, "{label}: {stall} s");
                assert_eq!(discontinuities(&sim), 1, "{label}");
                assert_played_once_in_order(&served, &label);
            }
        }
    }
}

/// A Period listed twice: the first of the two has no length.
#[test]
fn a_period_listed_twice_is_entered_once() {
    let mut packager = origin(30, Change::None);
    packager.period_twice = true;
    let (mut sim, served) = join(packager, JOINED);
    sim.run_for(120 * MICROS as u64);
    assert!(sim.errors.is_empty(), "{:?}", sim.errors);
    assert_eq!(discontinuities(&sim), 0);
    assert_played_once_in_order(&served, "twice");
    assert_at_the_edge(&sim, &served, "twice");
}

#[test]
fn a_malformed_list_is_not_a_restart() {
    for fault in [
        Fault::StrayZero,
        Fault::Repeated,
        Fault::Reversed,
        Fault::Rotated,
    ] {
        for window in [6, 30] {
            for malformed_for in [1, 100] {
                let label = format!("{fault:?}, window {window}, for {malformed_for}");
                let mut packager = origin(window, Change::None);
                packager.stamped = true;
                packager.malformed = Some((fault, CHANGED, CHANGED + malformed_for));
                let (mut sim, served) = join(packager, JOINED);
                let stall = longest_stall(&mut sim, &served, 300);
                assert!(stall <= 6, "{label}: {stall} s");
                assert_eq!(discontinuities(&sim), 0, "{label}");
                assert_played_once_in_order(&served, &label);
                assert_at_the_edge(&sim, &served, &label);
            }
        }
    }
}

/// The same malformed list again, with nothing more in it.
#[test]
fn a_malformed_list_that_does_not_grow_is_not_a_restart() {
    let mut packager = origin(30, Change::None);
    packager.stamped = true;
    packager.pause = 10;
    packager.malformed = Some((Fault::StrayZero, CHANGED - 1, CHANGED));
    let (mut sim, served) = join(packager, JOINED);
    sim.run_for(200 * MICROS as u64);
    assert_eq!(discontinuities(&sim), 0);
    assert_played_once_in_order(&served, "a pause");
    assert!(last_played(&served) > CHANGED);
}

#[test]
fn a_source_that_loops_plays_on_in_every_round() {
    for window in [4, 10, 60] {
        for length in [12, 30] {
            let label = format!("window {window}, a loop of {length}");
            let (mut sim, served) = join(origin(window, Change::Loop(length)), JOINED);
            let stall = longest_stall(&mut sim, &served, 400);
            println!("{label}: {stall} s without a segment");
            assert!(stall <= 20, "{label}: {stall} s");
            assert_played_once_in_order(&served, &label);
            assert_at_the_edge(&sim, &served, &label);
        }
    }
}

/// The edge that is up to date ends where playback did, so the one that lags is no restart.
#[test]
fn a_long_pause_with_an_edge_that_lags_further_is_waited_out() {
    let mut packager = origin(200, Change::None);
    packager.behind = vec![0, 70];
    packager.stamped = true;
    packager.pause = 75;
    let (mut sim, served) = join(packager, JOINED);
    sim.run_for(400 * MICROS as u64);
    assert_eq!(discontinuities(&sim), 0);
    assert_played_once_in_order(&served, "a pause");
}

/// The clock of the packager goes back too: the wait for the `publishTime` counts.
#[test]
fn a_restart_with_an_older_publish_time_is_one_wait() {
    let change = Change::Back {
        segments: 250,
        listed: false,
    };
    let mut packager = origin(30, change);
    packager.published_back = 3_600;
    let (mut sim, served) = join(packager, JOINED);
    let stall = longest_stall(&mut sim, &served, 400);
    println!("{stall} s without a segment");
    assert!(stall <= bound_s() + 10, "{stall} s");
    assert_played_once_in_order(&served, "a clock gone back");
}

#[test]
fn segments_listed_long_before_they_are_available_are_waited_for() {
    let change = Change::Back {
        segments: -100,
        listed: true,
    };
    let (mut sim, served) = join(origin(200, change), JOINED);
    sim.run_for(400 * MICROS as u64);
    assert_eq!(discontinuities(&sim), 0);
    assert_played_once_in_order(&served, "announced ahead");
    assert!(last_played(&served) > CHANGED);
}
