//! The fragments of one stream, or of both, fail for a while: that stream plays again once they
//! are back, and the other one never stops.

use crate::common;

use broadcast_net::failures::Failure;
use common::checks::*;
use common::scenario::*;
use common::synth::{Addressing, parse_segment_url};
use common::world::{HttpResp, Kind, MICROS, Outcome, Sim};
use dash_runtime::client::Output;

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
    let mut synth = with_utc(addressing);
    synth.tsb_us = Some(WINDOW_S * MICROS);
    let (mut sim, geo) = sim_with(synth, START, test_harness::dash::dash_config());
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

/// The failing segments and the finished ones queued behind them fill `max_inflight_segments`,
/// which all streams share, and each segment given up is a discontinuity for all of them.
#[test]
#[ignore = "#5275: a stream that fails holds up the other one; the fix belongs in client/engine"]
fn a_stream_whose_fragments_fail_leaves_the_other_alone() {
    for (failing, other) in [(AUDIO, VIDEO), (VIDEO, AUDIO)] {
        let lanes = LANES.into_iter().find(|lanes| *lanes == [failing]);
        let lanes = lanes.expect("listed");
        let report = outage(Addressing::Number, lanes, 60, How::Status(503));
        let (pause, missing) = (report.longest_pause(other), report.missing(other));
        let cuts = report.discontinuities();
        println!("{other}: longest pause {pause} s, {missing} segments missing, {cuts} cuts");
        assert!(pause <= FEW_SECONDS, "{other} paused for {pause} s");
        assert_eq!(missing, 0, "{other}");
        assert!(cuts <= 2, "{cuts} discontinuities");
    }
}

/// A segment whose request timed out about when it left the window is given up as expired, with a
/// discontinuity, and then asked for again and played: nothing is missing.
#[test]
#[ignore = "#5275: a discontinuity for a segment that is played; the fix belongs in client/engine"]
fn a_stream_that_loses_nothing_has_no_discontinuity() {
    let report = outage(Addressing::TimelineTime, &[VIDEO], 10, How::Hang);
    let missing = [AUDIO, VIDEO].map(|lane| report.missing(lane));
    assert_eq!((missing, report.discontinuities()), ([0, 0], 0));
}
