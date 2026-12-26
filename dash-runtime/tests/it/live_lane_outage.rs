//! The fragments of one stream, or of both, fail for a while: that stream plays again once they
//! are back, and the other one never stops.

use crate::common;

use broadcast_net::failures::Failure;
use common::checks::*;
use common::scenario::*;
use common::synth::{Addressing, MPD_URL, parse_segment_url};
use common::world::{HttpResp, Kind, MICROS, Outcome, Sim, World};
use dash_runtime::client::Output;
use test_harness::dash::goes_back::{Change, GoesBack, SEGMENT_US, Served};

const START: i64 = 130 * MICROS + 120_000;
const WINDOW_S: i64 = 20;
/// Seconds of playback before the outage, and after it.
const BEFORE: i64 = 20;
const AFTER: i64 = 60;

#[derive(Clone, Copy, Debug, PartialEq)]
enum How {
    Status(u16),
    Lost,
    Hang,
}

const HOW: [How; 4] = [How::Status(404), How::Status(503), How::Lost, How::Hang];

/// `lanes` fail for `outage` seconds.
fn outage(addressing: Addressing, lanes: &'static [&'static str], outage: i64, how: How) -> Report {
    outage_within(4, addressing, lanes, outage, how)
}

/// The same with `places` for segment requests.
fn outage_within(
    places: usize,
    addressing: Addressing,
    lanes: &'static [&'static str],
    outage: i64,
    how: How,
) -> Report {
    let mut synth = with_utc(addressing);
    synth.tsb_us = Some(WINDOW_S * MICROS);
    let geo = synth.geo();
    let mut sim = Sim::new(
        MPD_URL,
        test_harness::dash::dash_config(),
        test_harness::dash::pull_limits().with_max_inflight_segments(places),
        World::new(AST_US + START),
        Box::new(synth),
    );
    let down = AST_US + START + BEFORE * MICROS;
    let back = down + outage * MICROS;
    sim.fault = Some(Box::new(move |request, kind, at| {
        let (rep, _) = parse_segment_url(&request.url)?;
        let hit = *kind == Kind::Segment && lanes.contains(&&*rep) && (down..back).contains(&at);
        hit.then(|| match how {
            How::Status(status) => Outcome::Resp(HttpResp::status(status)),
            How::Lost => Outcome::Fail(Failure::Transport),
            How::Hang => Outcome::Hang,
        })
    }));
    sim.run_for(((BEFORE + outage + AFTER) * MICROS) as u64);
    Report { sim, geo, back }
}

struct Report {
    sim: Sim,
    geo: common::synth::Geo,
    back: i64,
}

impl Report {
    fn served(&self, lane: &str) -> Vec<SegReq> {
        let all = segment_requests(&self.sim, self.geo);
        let ok = |r: &SegReq| r.rep == lane && r.status == Some(200);
        all.into_iter().filter(ok).collect()
    }

    /// Seconds from the end of the outage to the first segment of `lane` served.
    fn resumes(&self, lane: &str) -> f64 {
        let served = self.served(lane);
        let first = served.iter().find(|r| r.send_utc_us >= self.back);
        first.map_or(f64::INFINITY, |r| {
            (r.send_utc_us - self.back) as f64 / MICROS as f64
        })
    }

    /// Segments between the last one served and the newest there is.
    fn behind(&self, lane: &str) -> i64 {
        let edge = self.geo.complete_count(self.sim.world.true_utc()) - 1;
        edge - self.served(lane).iter().map(|r| r.idx).max().unwrap_or(-1)
    }

    fn missing(&self, lane: &str) -> i64 {
        let mut idx: Vec<i64> = self.served(lane).iter().map(|r| r.idx).collect();
        idx.sort_unstable();
        idx.windows(2).map(|w| w[1] - w[0] - 1).sum()
    }

    fn discontinuities(&self) -> usize {
        self.sim.count(|o| matches!(o, Output::Discontinuity))
    }

    fn longest_pause(&self, lane: &str) -> f64 {
        let served = self.served(lane);
        let pause = served
            .windows(2)
            .map(|w| w[1].send_utc_us - w[0].send_utc_us);
        pause.max().unwrap_or(0) as f64 / MICROS as f64
    }
}

const AUDIO: &str = "A";
const VIDEO: &str = "V";
const LANES: [&[&str]; 3] = [&[AUDIO], &[VIDEO], &[AUDIO, VIDEO]];
/// The longest wait between two tries of the simulated host, and a segment.
const FEW_SECONDS: f64 = 6.0;
/// A request the server never answers ends after this long.
const TIMEOUT_S: f64 = 20.0;

/// Outages shorter and longer than the 20 s window.
#[test]
fn a_stream_whose_fragments_fail_for_a_while_plays_again() {
    for addressing in [Addressing::Number, Addressing::TimelineTime] {
        for lanes in LANES {
            for seconds in [10, 45] {
                for how in HOW {
                    let label = format!("{addressing:?} {lanes:?} {seconds} s {how:?}");
                    let report = outage(addressing, lanes, seconds, how);
                    no_fatal(&report.sim);
                    let hang = if how == How::Hang { TIMEOUT_S } else { 0.0 };
                    for lane in [AUDIO, VIDEO] {
                        let wait = report.resumes(lane);
                        assert!(wait <= FEW_SECONDS + hang, "{label}: {lane} after {wait} s");
                        assert!(report.behind(lane) <= 1, "{label}: {lane}");
                        if seconds < WINDOW_S && how != How::Hang {
                            assert_eq!(report.missing(lane), 0, "{label}: {lane}");
                        }
                    }
                    let lost = [AUDIO, VIDEO].iter().any(|lane| report.missing(lane) > 0);
                    let cuts = report.discontinuities();
                    assert!(cuts > 0 || !lost, "{label}: a gap without a discontinuity");
                }
            }
        }
    }
}

#[test]
fn a_stream_whose_fragments_fail_leaves_the_other_alone() {
    for places in [1, 2, 3, 4, 16] {
        for (failing, other) in [(AUDIO, VIDEO), (VIDEO, AUDIO)] {
            let lanes = LANES.into_iter().find(|lanes| *lanes == [failing]);
            let lanes = lanes.expect("listed");
            for how in [How::Status(503), How::Status(404), How::Lost] {
                let report = outage_within(places, Addressing::Number, lanes, 60, how);
                let (pause, missing) = (report.longest_pause(other), report.missing(other));
                let cuts = report.discontinuities();
                let label = format!("{places} places, {failing} {how:?}");
                println!("{label}: longest pause {pause} s, {missing} missing, {cuts} cuts");
                assert!(
                    pause <= FEW_SECONDS,
                    "{label}: {other} paused for {pause} s"
                );
                assert_eq!(missing, 0, "{label}: {other}");
                assert!(cuts <= 2, "{label}: {cuts} discontinuities");
            }
        }
    }
}

/// Seconds without a sample of `audio` or video, over the whole of `sim`.
fn longest_silence(sim: &mut Sim, served: &Served, audio: bool, seconds: i64) -> i64 {
    let count = |served: &Served| served.borrow().iter().filter(|(a, _)| *a == audio).count();
    let (mut longest, mut waited, mut seen) = (0, 0, count(served));
    for _ in 0..seconds {
        sim.run_for(MICROS as u64);
        let now = count(served);
        waited = if now > seen { 0 } else { waited + 1 };
        longest = longest.max(waited);
        seen = now;
    }
    longest
}

fn play_across_a_period(window: i64, late: i64, places: usize) -> (Sim, Served) {
    let packager = GoesBack::new(AST_US, window, 320, Change::NextPeriod { late });
    let served = packager.served.clone();
    let sim = Sim::new(
        MPD_URL,
        test_harness::dash::dash_config(),
        test_harness::dash::pull_limits().with_max_inflight_segments(places),
        World::new(AST_US + 300 * SEGMENT_US + 120_000),
        Box::new(packager),
    );
    (sim, served)
}

/// The next Period starts only once the one before it is done, so the segments its failing
/// stream has left are not all tried first.
#[test]
fn a_period_that_ends_while_a_stream_fails_is_left() {
    for places in [1, 2, 4] {
        let (mut sim, served) = play_across_a_period(200, 0, places);
        sim.fault = Some(Box::new(move |request, _, at| {
            let down = AST_US + 310 * SEGMENT_US..AST_US + 370 * SEGMENT_US;
            (request.url.contains("/audio/") && request.url.ends_with(".m4s") && down.contains(&at))
                .then(|| Outcome::Resp(HttpResp::status(503)))
        }));
        let silence = longest_silence(&mut sim, &served, false, 200);
        println!("{places} places: {silence} s without video");
        assert!(silence <= 20, "{places} places: {silence} s without video");
        assert!(longest_silence(&mut sim, &served, true, 40) <= 10);
        no_fatal(&sim);
    }
}

/// The Period before it has left the MPD when the next one is announced.
#[test]
fn a_period_announced_after_the_window_of_the_last_one_is_played() {
    for (window, late) in [(3, 5), (3, 10), (8, 4)] {
        let (mut sim, served) = play_across_a_period(window, late, 4);
        sim.run_for(200 * MICROS as u64);
        let last = served.borrow().iter().map(|(_, s)| *s).max();
        assert!(last > Some(390), "window {window}, late {late}: {last:?}");
        no_fatal(&sim);
    }
}

/// A segment whose request timed out about when it left the window is given up as expired, with a
/// discontinuity, and then asked for again and played: nothing is missing.
#[test]
fn a_stream_that_loses_nothing_has_no_discontinuity() {
    let report = outage(Addressing::TimelineTime, &[VIDEO], 10, How::Hang);
    let missing = [AUDIO, VIDEO].map(|lane| report.missing(lane));
    assert_eq!((missing, report.discontinuities()), ([0, 0], 0));
}
