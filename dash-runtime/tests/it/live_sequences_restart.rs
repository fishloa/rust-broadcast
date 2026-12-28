//! A live timeline whose media time goes back between two MPDs within its Period (#5299):
//! 3 and 10 segments back, short and long windows, with and without Segment Sequences
//! (`S@k`), every addressing mode. After the step is followed the media plays once, in order,
//! with no part of a sequence left out; an old copy of the MPD from a lagging edge is not
//! followed.
//!
//! **Spec:** ISO/IEC 23009-1:2026 5.3.9.6.1 (`S@t`), 5.3.9.7 (Segment Sequences, `S@k`,
//! `$SubNumber$`), 5.3.9.5.3 (`@startNumber`).

use crate::common;

use common::scenario::AST_US;
use common::synth::{MPD_URL, Pool};
use common::world::{HttpReq, HttpResp, MICROS, Origin, Outcome, Sim, World, xs_datetime_ms};
use dash_runtime::client::Output;

const SEGMENT_US: i64 = 2 * MICROS;
const PARTS: i64 = 4;
const VIDEO_TS: i64 = 90_000;
const AUDIO_TS: i64 = 48_000;
const UTC_URL: &str = "http://utc.test/xsdate";
const JOINED: i64 = 300;
const AT: i64 = JOINED + 20;
const RUN_US: u64 = 100 * MICROS as u64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    NumDur,
    TlNum,
    TlTime,
    ListTl,
    SeqNum,
    SeqTime,
}

const MODES: [Mode; 6] = [
    Mode::NumDur,
    Mode::TlNum,
    Mode::TlTime,
    Mode::ListTl,
    Mode::SeqNum,
    Mode::SeqTime,
];

impl Mode {
    fn sequences(self) -> bool {
        matches!(self, Mode::SeqNum | Mode::SeqTime)
    }
}

type Served = std::rc::Rc<std::cell::RefCell<Vec<(bool, i64, i64)>>>;

struct Sequences {
    window: i64,
    at: i64,
    back: i64,
    mode: Mode,
    lag: Option<i64>,
    numbers: bool,
    publish: bool,
    /// At this segment the origin pauses: the media time of every segment
    /// from it on jumps ahead by this many segments.
    pause: Option<(i64, i64)>,
    answers: usize,
    pool: Pool,
    served: Served,
}

impl Sequences {
    fn complete_at(&self, at_us: i64) -> i64 {
        let mut n = (at_us / SEGMENT_US).max(0);
        while n > 0 && (self.listed(n - 1) + 1) * SEGMENT_US > at_us {
            n -= 1;
        }
        while (self.listed(n) + 1) * SEGMENT_US <= at_us {
            n += 1;
        }
        n
    }

    fn listed(&self, i: i64) -> i64 {
        let t = if i >= self.at { i - self.back } else { i };
        match self.pause {
            Some((from, by)) if i >= from => t + by,
            _ => t,
        }
    }

    fn mpd(&self, complete: i64, behind: i64, published: i64) -> String {
        let first = (complete - behind - self.window).max(0);
        let last = complete - behind;
        let list: Vec<i64> = (first..last).collect();
        let k = if self.mode.sequences() { PARTS } else { 1 };
        let set = |kind: &str, ts: i64| {
            let d = SEGMENT_US / MICROS * ts;
            let entries: String = list
                .iter()
                .map(|i| {
                    let t = self.listed(*i) * d;
                    if self.mode.sequences() {
                        format!(r#"<S t="{t}" d="{d}" k="{PARTS}"/>"#)
                    } else {
                        format!(r#"<S t="{t}" d="{d}"/>"#)
                    }
                })
                .collect();
            let (number, sub) = if self.mode.sequences() {
                (list.first().map_or(1, |i| i + 1), "_$SubNumber$")
            } else {
                (list.first().map_or(1, |i| i + 1), "")
            };
            let init = "seg/$RepresentationID$/init.mp4";
            let media = match self.mode {
                Mode::NumDur | Mode::TlNum | Mode::SeqNum => {
                    format!("seg/{kind}/$Number${sub}.m4s")
                }
                Mode::TlTime | Mode::SeqTime => format!("seg/{kind}/$Time${sub}.m4s"),
                Mode::ListTl => String::new(),
            };
            let number_attr = match (self.mode, self.numbers) {
                (Mode::NumDur, true) => r#" startNumber="1""#.to_string(),
                (_, true) => format!(r#" startNumber="{number}""#),
                (_, false) => String::new(),
            };
            let body = match self.mode {
                Mode::NumDur => format!(
                    r#"<SegmentTemplate timescale="{ts}" duration="{d}"{number_attr} media="{media}" initialization="{init}"/>"#
                ),
                Mode::ListTl => {
                    let urls: String = list
                        .iter()
                        .map(|i| format!(r#"<SegmentURL media="seg/{kind}/i{i}.m4s"/>"#))
                        .collect();
                    format!(
                        r#"<SegmentList timescale="{ts}"{number_attr}><Initialization sourceURL="seg/{kind}/init.mp4"/><SegmentTimeline>{entries}</SegmentTimeline>{urls}</SegmentList>"#
                    )
                }
                _ => format!(
                    r#"<SegmentTemplate timescale="{ts}"{number_attr} media="{media}" initialization="{init}"><SegmentTimeline>{entries}</SegmentTimeline></SegmentTemplate>"#
                ),
            };
            format!(
                r#"<AdaptationSet contentType="{kind}" mimeType="{kind}/mp4" segmentAlignment="true" startWithSAP="1">{body}<Representation id="{kind}" bandwidth="62440"/></AdaptationSet>"#
            )
        };
        let _ = k;
        let publish = if self.publish {
            format!(r#" publishTime="{}""#, xs_datetime_ms(AST_US + published))
        } else {
            String::new()
        };
        format!(
            r#"<?xml version="1.0"?><MPD xmlns="urn:mpeg:dash:schema:mpd:2011" profiles="urn:mpeg:dash:profile:isoff-live:2011" type="dynamic" availabilityStartTime="{}"{publish} minimumUpdatePeriod="PT2S" timeShiftBufferDepth="PT{}S" suggestedPresentationDelay="PT6S" minBufferTime="PT2S" maxSegmentDuration="PT2S"><Period id="P0" start="PT0S">{}{}</Period><UTCTiming schemeIdUri="urn:mpeg:dash:utc:http-xsdate:2014" value="{UTC_URL}"/></MPD>"#,
            xs_datetime_ms(AST_US),
            self.window * SEGMENT_US / MICROS,
            set("video", VIDEO_TS),
            set("audio", AUDIO_TS),
        )
    }

    fn resolve(&self, complete: i64, kind: &str, file: &str, ts: i64) -> Option<(i64, i64)> {
        let name = file.strip_suffix(".m4s")?;
        let (head, sub) = match name.split_once('_') {
            Some((h, s)) => (h, s.parse::<i64>().ok()?),
            None => (name, 0),
        };
        if self.mode.sequences() && !(0..PARTS).contains(&sub) {
            return None;
        }
        let i = match self.mode {
            Mode::NumDur | Mode::TlNum | Mode::SeqNum => head.parse::<i64>().ok()? - 1,
            Mode::TlTime | Mode::SeqTime => {
                let time = head.parse::<i64>().ok()?;
                let seq = time * MICROS / ts / SEGMENT_US;
                (0..complete).rev().find(|i| self.listed(*i) == seq)?
            }
            Mode::ListTl => head.strip_prefix('i')?.parse::<i64>().ok()?,
        };
        let _ = kind;
        Some((i, sub))
    }
}

impl Origin for Sequences {
    fn serve(&mut self, at_utc_us: i64, req: &HttpReq) -> Outcome {
        if req.url == UTC_URL {
            return Outcome::Resp(HttpResp::ok(xs_datetime_ms(at_utc_us).into_bytes()));
        }
        let at_us = at_utc_us - AST_US;
        let complete = match self.pause {
            Some(_) => self.complete_at(at_us),
            None => at_us / SEGMENT_US,
        };
        if req.url == MPD_URL {
            let behind = match self.lag {
                Some(lag) => [0, lag, lag][self.answers % 3],
                None => 0,
            };
            self.answers += 1;
            let published = at_us - behind * SEGMENT_US;
            return Outcome::Resp(HttpResp::ok(
                self.mpd(complete, behind, published).into_bytes(),
            ));
        }
        let mut parts = req.url.rsplit('/');
        let (Some(file), Some(kind)) = (parts.next(), parts.next()) else {
            return Outcome::Fail(broadcast_net::failures::Failure::Transport);
        };
        let audio = kind == "audio";
        let (init, media, ts) = if audio {
            (&self.pool.audio_init, &self.pool.audio, AUDIO_TS)
        } else {
            (&self.pool.video_init, &self.pool.video, VIDEO_TS)
        };
        if file == "init.mp4" {
            return Outcome::Resp(HttpResp::ok(init.clone()));
        }
        let Some((segment, sub)) = self.resolve(complete, kind, file, ts) else {
            return Outcome::Resp(HttpResp::status(404));
        };
        if segment >= complete || segment < 0 {
            return Outcome::Resp(HttpResp::status(404));
        }
        self.served.borrow_mut().push((audio, segment, sub));
        let body = &media[segment as usize % media.len()];
        Outcome::Resp(HttpResp::ok(body.clone()))
    }
}

fn run(mode: Mode, window: i64, back: i64, lag: Option<i64>) -> (Sim, Served) {
    run_at(mode, window, back, lag, 120_000)
}

fn run_at(mode: Mode, window: i64, back: i64, lag: Option<i64>, offset_us: i64) -> (Sim, Served) {
    run_with(mode, window, back, lag, offset_us, true, false)
}

fn run_with(
    mode: Mode,
    window: i64,
    back: i64,
    lag: Option<i64>,
    offset_us: i64,
    numbers: bool,
    publish: bool,
) -> (Sim, Served) {
    let origin = Sequences {
        window,
        at: AT,
        back,
        mode,
        lag,
        numbers,
        publish,
        pause: None,
        answers: 0,
        pool: Pool::load(),
        served: Served::default(),
    };
    let served = origin.served.clone();
    let world = World::new(AST_US + JOINED * SEGMENT_US + offset_us);
    let mut sim = Sim::new(
        MPD_URL,
        test_harness::dash::dash_config(),
        test_harness::dash::pull_limits(),
        world,
        Box::new(origin),
    );
    sim.run_for(RUN_US);
    (sim, served)
}

fn parts_of(mode: Mode) -> i64 {
    if mode.sequences() { PARTS } else { 1 }
}

/// After the restart is followed, every segment (or every part of every sequence) is
/// requested once, in order, nothing skipped after the first one; the discontinuity and
/// stall are bounded by what the origin lost plus two refreshes.
fn assert_clean(sim: &Sim, served: &Served, mode: Mode, back: i64, label: &str) {
    let parts = parts_of(mode);
    let played = served.borrow().clone();
    for audio in [false, true] {
        let got: Vec<(i64, i64)> = played
            .iter()
            .filter(|(a, _, _)| *a == audio)
            .map(|(_, seq, sub)| (*seq, *sub))
            .collect();
        let mut seen = std::collections::BTreeSet::new();
        for pair in &got {
            assert!(
                seen.insert(*pair),
                "{label}: {pair:?} played twice: {got:?}"
            );
        }
        let tail = &got[got.len().saturating_sub(40)..];
        assert!(
            tail.windows(2).all(|w| {
                (w[0].1 + 1) % parts == w[1].1
                    && (w[0].1 == parts - 1 || w[1].0 == w[0].0 + 1 || w[1].0 == w[0].0)
                    && w[1].0 >= w[0].0
            }),
            "{label}: parts skipped or out of order: {tail:?}"
        );
        let seqs: Vec<i64> = got
            .iter()
            .map(|(s, _)| *s)
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
        let worst = seqs.windows(2).map(|w| w[1] - w[0] - 1).max().unwrap_or(0);
        assert!(
            worst <= back + 2,
            "{label}: lost {worst} segments after the step, the origin lost {back}"
        );
        let at = got.iter().position(|(s, _)| *s >= AT - back).unwrap_or(0);
        assert!(
            at < got.len(),
            "{label}: nothing played after the step: {got:?} errors {:?}",
            sim.errors
        );
    }
    assert!(sim.fatal().is_none(), "{label}: {:?}", sim.fatal());
    assert!(
        sim.count(|o| matches!(o, Output::Discontinuity)) <= 2,
        "{label}: too many discontinuities"
    );
    let _ = back;
}

#[test]
fn a_step_back_between_two_mpds_plays_every_mode_in_order() {
    for mode in MODES {
        for window in [3, 8, 30] {
            for back in [3, 10] {
                let label = format!("{mode:?}, window {window}, back {back}");
                let (sim, served) = run(mode, window, back, None);
                assert_clean(&sim, &served, mode, back, &label);
            }
        }
    }
}

fn assert_copy_not_followed(sim: &Sim, served: &Served, label: &str) {
    let played = served.borrow().clone();
    for audio in [false, true] {
        let got: Vec<(i64, i64)> = played
            .iter()
            .filter(|(a, _, _)| *a == audio)
            .map(|(_, seq, sub)| (*seq, *sub))
            .collect();
        let mut seen = std::collections::BTreeSet::new();
        for s in &got {
            assert!(seen.insert(*s), "{label}: {s:?} played twice: {got:?}");
        }
        assert!(
            got.windows(2).all(|w| w[1] >= w[0]),
            "{label}: went back: {got:?}"
        );
    }
    assert_eq!(
        sim.count(|o| matches!(o, Output::Discontinuity)),
        0,
        "{label}: a copy was followed"
    );
}

/// Only the segment numbers tell the copy from the restart: the MPD states no
/// `@publishTime`.
#[test]
fn an_old_edge_copy_is_not_followed_by_its_number() {
    for mode in MODES {
        for window in [8, 30, 200] {
            let label = format!("{mode:?}, window {window}");
            let (sim, served) = run_with(mode, window, 0, Some(70), 120_000, true, false);
            assert_copy_not_followed(&sim, &served, &label);
        }
    }
}

/// Only `@publishTime` tells the copy from the restart: the origin states none
/// of the segment numbers, so every MPD lists numbers 1 to the window.
#[test]
fn an_old_edge_copy_is_not_followed_by_its_publish_time() {
    for mode in [Mode::TlTime, Mode::SeqTime, Mode::ListTl] {
        for window in [8, 30, 200] {
            let label = format!("{mode:?}, window {window}");
            let (sim, served) = run_with(mode, window, 0, Some(70), 120_000, false, true);
            assert_copy_not_followed(&sim, &served, &label);
        }
    }
}

/// Nothing tells: no `@startNumber`, no `@publishTime`, and two of three answers come from edges that
/// lag, so a second MPD that agrees and goes on is just another copy. A healthy stream plays on.
#[test]
fn an_old_edge_copy_that_nothing_tells_from_a_restart_is_not_followed() {
    for mode in [Mode::TlTime, Mode::SeqTime, Mode::ListTl] {
        for (window, lag) in [(8, 9), (8, 25), (30, 25), (30, 70), (200, 70)] {
            let label = format!("{mode:?}, window {window}, edges {lag} behind");
            let (sim, served) = run_with(mode, window, 0, Some(lag), 120_000, false, false);
            assert_copy_not_followed(&sim, &served, &label);
        }
    }
}

#[test]
fn a_step_back_at_the_start_of_a_sequence_and_with_a_long_window() {
    for mode in MODES {
        for (window, back) in [(3, 3), (8, 3), (30, 10), (90, 10), (200, 40)] {
            let label = format!("{mode:?}, window {window}, back {back}");
            let (sim, served) = run_at(mode, window, back, None, 0);
            assert_clean(&sim, &served, mode, back, &label);
        }
    }
}

/// A step back followed, then the origin pauses and goes on: the list jumps ahead by the
/// pause; nothing after it is lost or played twice.
#[test]
fn a_pause_after_a_followed_step_back_keeps_playing() {
    let origin = Sequences {
        window: 5,
        at: AT,
        back: 3,
        mode: Mode::ListTl,
        lag: Some(9),
        numbers: true,
        publish: false,
        pause: Some((AT + 30, 48)),
        answers: 0,
        pool: Pool::load(),
        served: Served::default(),
    };
    let served = origin.served.clone();
    let world = World::new(AST_US + JOINED * SEGMENT_US + 120_000);
    let mut sim = Sim::new(
        MPD_URL,
        test_harness::dash::dash_config(),
        test_harness::dash::pull_limits(),
        world,
        Box::new(origin),
    );
    sim.run_for(400 * MICROS as u64);
    let played = served.borrow().clone();
    for audio in [false, true] {
        let got: Vec<i64> = played
            .iter()
            .filter(|(a, _, _)| *a == audio)
            .map(|(_, seq, _)| *seq)
            .collect();
        let mut seen = std::collections::BTreeSet::new();
        for s in &got {
            assert!(seen.insert(*s), "pause: {s} played twice: {got:?}");
        }
        let after: Vec<i64> = got.iter().copied().filter(|s| *s > AT + 30).collect();
        assert!(
            !after.is_empty(),
            "nothing played after the pause: {:?} seg {} mpd {}",
            got.last(),
            sim.requests(common::world::Kind::Segment).len(),
            sim.requests(common::world::Kind::Mpd).len()
        );
        let mut t = after.clone();
        t.sort_unstable();
        t.dedup();
        let worst = t.windows(2).map(|w| w[1] - w[0] - 1).max().unwrap_or(0);
        assert!(worst <= 2, "pause: lost {worst} segments after it: {t:?}");
    }
    assert!(sim.fatal().is_none());
}
