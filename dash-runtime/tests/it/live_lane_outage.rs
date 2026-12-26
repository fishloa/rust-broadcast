//! The fragments of one stream, or of both, fail for a while: that stream plays again once they
//! are back, and the other one never stops.

use std::collections::BTreeSet;

use crate::common;

use broadcast_net::failures::Failure;
use common::checks::*;
use common::scenario::*;
use common::synth::{Addressing, MPD_URL, parse_segment_url};
use common::world::{HttpResp, Kind, MICROS, Outcome, Sim, World};
use dash_runtime::client::Output;
use test_harness::dash::goes_back::{Change, GoesBack, SEGMENT_US, Served};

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
#[derive(Clone, Copy)]
struct Case {
    /// For segment requests.
    places: usize,
    addressing: Addressing,
    lanes: &'static [&'static str],
    outage: i64,
    how: How,
    /// The seconds before the join, of the time-shift buffer, from one MPD to the next and
    /// behind the live edge.
    start: i64,
    window: i64,
    refresh: i64,
    delay: i64,
}

const CASE: Case = Case {
    places: 4,
    addressing: Addressing::Number,
    lanes: &[AUDIO],
    outage: 60,
    how: How::Status(503),
    start: 130,
    window: WINDOW_S,
    refresh: 2,
    delay: 6,
};

fn play(case: Case) -> Report {
    let mut synth = with_utc(case.addressing);
    synth.tsb_us = Some(case.window * MICROS);
    synth.mup_us = Some(case.refresh * MICROS);
    synth.spd_us = Some(case.delay * MICROS);
    synth.window = (case.window * MICROS / synth.seg_us) as u64;
    let geo = synth.geo();
    let start = AST_US + case.start * MICROS + 120_000;
    let mut sim = Sim::new(
        MPD_URL,
        test_harness::dash::dash_config(),
        test_harness::dash::pull_limits().with_max_inflight_segments(case.places),
        World::new(start),
        Box::new(synth),
    );
    let down = start
        + if case.delay > BEFORE {
            0
        } else {
            BEFORE * MICROS
        };
    let back = down + case.outage * MICROS;
    sim.fault = Some(Box::new(move |request, kind, at| {
        let (rep, _) = parse_segment_url(&request.url)?;
        let hit =
            *kind == Kind::Segment && case.lanes.contains(&&*rep) && (down..back).contains(&at);
        hit.then(|| match case.how {
            How::Status(status) => Outcome::Resp(HttpResp::status(status)),
            How::Lost => Outcome::Fail(Failure::Transport),
            How::Hang => Outcome::Hang,
        })
    }));
    sim.run_for(((BEFORE + case.outage + AFTER) * MICROS) as u64);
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

    /// The most segments of video asked for past the newest one of audio.
    fn lead(&self) -> i64 {
        let (mut audio, mut video, mut lead) = (0, 0, 0);
        for r in segment_requests(&self.sim, self.geo) {
            let newest = if r.rep == AUDIO {
                &mut audio
            } else {
                &mut video
            };
            *newest = r.idx.max(*newest);
            if audio > 0 {
                lead = lead.max(video - audio);
            }
        }
        lead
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
                    let report = play(Case {
                        addressing,
                        lanes,
                        outage: seconds,
                        how,
                        ..CASE
                    });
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
                let report = play(Case {
                    places,
                    lanes,
                    how,
                    ..CASE
                });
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

/// The segments between the first and the last one of audio that were not served.
fn missing_audio(served: &Served) -> Vec<i64> {
    let audio: BTreeSet<i64> = served
        .borrow()
        .iter()
        .filter(|s| s.0)
        .map(|s| s.1)
        .collect();
    let (first, last) = (audio.first().copied(), audio.last().copied());
    let all = first.zip(last).map_or(0..0, |(first, last)| first..last);
    all.filter(|s| !audio.contains(s)).collect()
}

/// The audio segments fail from the time of one segment to that of another.
fn fail_audio(sim: &mut Sim, segments: core::ops::Range<i64>) {
    let down = AST_US + segments.start * SEGMENT_US..AST_US + segments.end * SEGMENT_US;
    sim.fault = Some(Box::new(move |request, _, at| {
        (request.url.contains("/audio/") && request.url.ends_with(".m4s") && down.contains(&at))
            .then(|| Outcome::Resp(HttpResp::status(503)))
    }));
}

/// The next Period starts only once the one before it is done, so the segments its failing
/// stream has left are not all tried first.
#[test]
fn a_period_that_ends_while_a_stream_fails_is_left() {
    for places in [1, 2, 4] {
        let (mut sim, served) = play_across_a_period(200, 0, places);
        fail_audio(&mut sim, 310..370);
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
    let report = play(Case {
        addressing: Addressing::TimelineTime,
        lanes: &[VIDEO],
        outage: 10,
        how: How::Hang,
        ..CASE
    });
    let missing = [AUDIO, VIDEO].map(|lane| report.missing(lane));
    assert_eq!((missing, report.discontinuities()), ([0, 0], 0));
}

/// An outage longer than the time-shift buffer.
#[test]
fn all_streams_play_again_after_the_window_has_passed() {
    for addressing in [Addressing::Number, Addressing::TimelineTime] {
        for places in [1, 4, 16] {
            for how in [404, 410, 425, 503].map(How::Status) {
                let report = play(Case {
                    places,
                    addressing,
                    lanes: LANES[2],
                    how,
                    window: 10,
                    ..CASE
                });
                no_fatal(&report.sim);
                for lane in [AUDIO, VIDEO] {
                    let wait = report.resumes(lane);
                    let label = format!("{addressing:?}, {places} places, {how:?}: {lane}");
                    assert!(wait <= FEW_SECONDS, "{label} after {wait} s");
                    assert!(report.behind(lane) <= 1, "{label}");
                }
            }
        }
    }
}

/// The other stream plays on while the failing one waits for a server that does not answer, for
/// the next MPD, or for a segment that is too early with one place for both.
#[test]
fn what_the_failing_stream_waits_for_does_not_hold_up_the_other() {
    let hanging = Case {
        window: 10,
        outage: 120,
        how: How::Hang,
        ..CASE
    };
    let rare_mpds = Case {
        addressing: Addressing::TimelineTime,
        refresh: 10,
        ..CASE
    };
    let too_early = Case {
        places: 1,
        window: 30,
        how: How::Status(425),
        ..CASE
    };
    for (label, case) in [
        ("hanging", hanging),
        ("rare MPDs", rare_mpds),
        ("too early", too_early),
    ] {
        let report = play(case);
        let pause = report.longest_pause(VIDEO);
        assert!(pause <= FEW_SECONDS, "{label}: {pause} s");
        assert_eq!(report.missing(VIDEO), 0, "{label}");
    }
}

/// Far behind the live edge the healthy stream has segments to run on to.
#[test]
fn a_stream_runs_ahead_of_a_failing_one_by_max_doubt_at_most() {
    let max_doubt = test_harness::dash::dash_config().max_doubt.as_secs() as i64;
    for how in [How::Status(503), How::Hang] {
        let report = play(Case {
            start: 700,
            window: 600,
            delay: 400,
            outage: 100,
            how,
            ..CASE
        });
        let lead = report.lead() * SEGMENT_US / MICROS;
        assert!(lead > 0 && lead <= max_doubt, "{how:?}: {lead} s ahead");
    }
}

/// The run of lost segments is one discontinuity where it begins, and one where the stream goes
/// on when the other one was output in between.
#[test]
fn a_run_of_lost_segments_has_a_discontinuity_at_each_end() {
    for (lanes, cuts) in [(LANES[0], 2), (LANES[2], 1)] {
        let report = play(Case {
            addressing: Addressing::TimelineTime,
            lanes,
            outage: 45,
            ..CASE
        });
        assert_eq!(report.discontinuities(), cuts, "{lanes:?}");
    }
}

/// One audio segment is lost and the next one takes a minute, while those after it come: they are not left behind at the end of the Period.
#[test]
fn a_stream_that_gets_segments_again_gets_the_rest_of_its_period() {
    let (mut sim, served) = play_across_a_period(200, 0, 4);
    let url = |segment: i64| format!("/audio/{}.m4s", segment * SEGMENT_US / MICROS * 48_000);
    let (lost, late) = (url(298), url(299));
    let rtt = sim.rtt_us;
    sim.rtt_fn = Some(Box::new(move |_, url, _| {
        Some(if url.ends_with(&late) {
            60 * MICROS as u64
        } else {
            rtt
        })
    }));
    sim.fault = Some(Box::new(move |request, _, _| {
        let fails = request.url.ends_with(&lost);
        fails.then(|| Outcome::Resp(HttpResp::status(503)))
    }));
    sim.run_for(150 * MICROS as u64);
    assert_eq!(missing_audio(&served), [298]);
}

/// The audio fails across the end of a Period, but not for long enough to lose a segment.
#[test]
fn a_stream_that_has_lost_nothing_gets_the_rest_of_its_period() {
    for places in [1, 2, 4] {
        let (mut sim, served) = play_across_a_period(200, 0, places);
        fail_audio(&mut sim, 315..322);
        sim.run_for(150 * MICROS as u64);
        let mut audio: Vec<i64> = served
            .borrow()
            .iter()
            .filter(|s| s.0)
            .map(|s| s.1)
            .collect();
        audio.sort_unstable();
        let gap = audio.windows(2).find(|w| w[1] - w[0] > 1);
        assert_eq!(gap, None, "{places} places");
    }
}

/// The Period stays in the MPD after all its segments have left the time-shift buffer.
#[test]
fn a_period_whose_rest_has_expired_is_left() {
    for places in [1, 4] {
        let origin = || {
            let mut synth = with_utc(Addressing::Number);
            synth.period_starts_us = vec![0, 160 * MICROS];
            synth.tsb_us = None;
            synth
        };
        let (mut listed, mut synth) = (origin(), origin());
        synth.mpd_override = Some(Box::new(move |at| {
            let refresh = " minimumUpdatePeriod";
            let window = format!(r#" timeShiftBufferDepth="PT10S"{refresh}"#);
            Some(listed.mpd_at(at).replace(refresh, &window))
        }));
        let geo = synth.geo();
        let mut sim = Sim::new(
            MPD_URL,
            test_harness::dash::dash_config(),
            test_harness::dash::pull_limits().with_max_inflight_segments(places),
            World::new(AST_US + 130 * MICROS),
            Box::new(synth),
        );
        let down = AST_US + 150 * MICROS..AST_US + 175 * MICROS;
        sim.fault = Some(Box::new(move |_, kind, at| {
            (*kind == Kind::Segment && down.contains(&at))
                .then(|| Outcome::Resp(HttpResp::status(503)))
        }));
        sim.run_for(100 * MICROS as u64);
        let requests = segment_requests(&sim, geo);
        for lane in ["A1", "V1"] {
            let last = requests.iter().filter(|r| r.rep == lane).map(|r| r.idx);
            assert!(last.max() >= Some(110), "{places} places: {lane}");
        }
    }
}
