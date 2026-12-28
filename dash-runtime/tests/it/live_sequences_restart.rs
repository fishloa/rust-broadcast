//! A live timeline of Segment Sequences (`S@k`) whose media time goes back within its Period
//! (#5299): once the restart is followed, every Segment Sequence is requested in full, once, in
//! order.
//!
//! **Spec:** ISO/IEC 23009-1:2026 5.3.9.7 (Segment Sequences, `S@k`, `$SubNumber$`) and 5.3.9.6.1
//! (`S@t`).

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

type Served = std::rc::Rc<std::cell::RefCell<Vec<(bool, i64, i64)>>>;

struct Sequences {
    window: i64,
    at: i64,
    back: i64,
    pool: Pool,
    served: Served,
}

impl Sequences {
    fn times(&self, listed: core::ops::Range<i64>) -> Vec<i64> {
        listed
            .map(|s| if s >= self.at { s - self.back } else { s })
            .collect()
    }

    fn mpd(&self, complete: i64) -> String {
        let first = (complete - self.window).max(0);
        let list = self.times(first..complete);
        let set = |kind: &str, ts: i64| {
            let d = SEGMENT_US / MICROS * ts;
            let entries: String = list
                .iter()
                .map(|t| format!(r#"<S t="{}" d="{d}" k="4"/>"#, t * d))
                .collect();
            format!(
                r#"<AdaptationSet contentType="{kind}" mimeType="{kind}/mp4" segmentAlignment="true" startWithSAP="1"><SegmentTemplate timescale="{ts}" media="seg/{kind}/$Time$_$SubNumber$.m4s" initialization="seg/{kind}/init.mp4"><SegmentTimeline>{entries}</SegmentTimeline></SegmentTemplate><Representation id="{kind}" bandwidth="62440"/></AdaptationSet>"#
            )
        };
        format!(
            r#"<?xml version="1.0"?><MPD xmlns="urn:mpeg:dash:schema:mpd:2011" profiles="urn:mpeg:dash:profile:isoff-live:2011" type="dynamic" availabilityStartTime="{}" publishTime="{}" minimumUpdatePeriod="PT2S" timeShiftBufferDepth="PT{}S" suggestedPresentationDelay="PT6S" minBufferTime="PT2S" maxSegmentDuration="PT2S"><Period id="P0" start="PT0S">{}{}</Period><UTCTiming schemeIdUri="urn:mpeg:dash:utc:http-xsdate:2014" value="{UTC_URL}"/></MPD>"#,
            xs_datetime_ms(AST_US),
            xs_datetime_ms(AST_US + self.at * SEGMENT_US),
            self.window * SEGMENT_US / MICROS,
            set("video", VIDEO_TS),
            set("audio", AUDIO_TS),
        )
    }
}

impl Origin for Sequences {
    fn serve(&mut self, at_utc_us: i64, req: &HttpReq) -> Outcome {
        if req.url == UTC_URL {
            return Outcome::Resp(HttpResp::ok(xs_datetime_ms(at_utc_us).into_bytes()));
        }
        let at_us = at_utc_us - AST_US;
        let complete = at_us / SEGMENT_US;
        if req.url == MPD_URL {
            return Outcome::Resp(HttpResp::ok(self.mpd(complete).into_bytes()));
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
        let Some(name) = file.strip_suffix(".m4s") else {
            return Outcome::Fail(broadcast_net::failures::Failure::Transport);
        };
        let Some((time, sub)) = name.split_once('_') else {
            return Outcome::Resp(HttpResp::status(404));
        };
        let (Ok(time), Ok(sub)) = (time.parse::<i64>(), sub.parse::<i64>()) else {
            return Outcome::Resp(HttpResp::status(404));
        };
        let seq = time * MICROS / ts / SEGMENT_US;
        let segment = (0..complete).rev().find(|s| {
            let listed = if *s >= self.at { *s - self.back } else { *s };
            listed == seq
        });
        let Some(segment) = segment else {
            return Outcome::Resp(HttpResp::status(404));
        };
        if !(0..PARTS).contains(&sub) {
            return Outcome::Resp(HttpResp::status(404));
        }
        self.served.borrow_mut().push((audio, segment, sub));
        let body = &media[segment as usize % media.len()];
        Outcome::Resp(HttpResp::ok(body.clone()))
    }
}

fn run(window: i64, back: i64, delay_into_sequence_us: i64) -> (Sim, Served) {
    let origin = Sequences {
        window,
        at: JOINED + 20,
        back,
        pool: Pool::load(),
        served: Served::default(),
    };
    let served = origin.served.clone();
    let world = World::new(AST_US + JOINED * SEGMENT_US + 120_000 + delay_into_sequence_us);
    let mut sim = Sim::new(
        MPD_URL,
        test_harness::dash::dash_config(),
        test_harness::dash::pull_limits(),
        world,
        Box::new(origin),
    );
    sim.run_for(120 * MICROS as u64);
    (sim, served)
}

/// After the restart is followed, each Segment Sequence is requested with all four Partial
/// Segments, in order, once: no request after the first full sequence skips a part.
fn assert_full_sequences(sim: &Sim, served: &Served, label: &str) {
    let played = served.borrow().clone();
    for audio in [false, true] {
        let seqs: Vec<(i64, i64)> = played
            .iter()
            .filter(|(a, _, _)| *a == audio)
            .map(|(_, seq, sub)| (*seq, *sub))
            .collect();
        let mut seen = std::collections::BTreeSet::new();
        for pair in &seqs {
            assert!(
                seen.insert(*pair),
                "{label}: {pair:?} played twice: {seqs:?}"
            );
        }
        let complete = seqs.windows(2).any(|w| w[0].1 == 0 && w[1].1 == 1);
        assert!(complete, "{label}: no full sequence played: {seqs:?}");
        let start = seqs
            .iter()
            .position(|(_, sub)| *sub == 0)
            .unwrap_or(seqs.len());
        let tail: Vec<(i64, i64)> = seqs[start..].to_vec();
        assert!(
            tail.windows(2).all(
                |w| (w[0].1 + 1) % PARTS == w[1].1 && (w[0].1 == PARTS - 1 || w[0].0 == w[1].0)
            ),
            "{label}: parts skipped or out of order after the restart: {tail:?}"
        );
    }
    assert!(sim.fatal().is_none(), "{label}: {:?}", sim.fatal());
    assert!(
        sim.count(|o| matches!(o, Output::Discontinuity)) <= 2,
        "{label}: too many discontinuities"
    );
}

#[test]
fn a_restart_in_the_middle_of_a_sequence_plays_every_sequence_in_full() {
    for window in [3, 8, 30] {
        let label = format!("window {window}");
        let (sim, served) = run(window, 3, 600_000);
        assert_full_sequences(&sim, &served, &label);
    }
}

#[test]
fn a_restart_at_the_start_of_a_sequence_plays_every_sequence_in_full() {
    for window in [3, 8, 30] {
        let label = format!("window {window}");
        let (sim, served) = run(window, 3, 0);
        assert_full_sequences(&sim, &served, &label);
    }
}

#[test]
fn ten_segments_back_within_a_period_play_every_sequence_in_full() {
    for window in [30, 90, 200] {
        for back in [10, 40] {
            let label = format!("window {window}, back {back}");
            let (sim, served) = run(window, back, 300_000);
            assert_full_sequences(&sim, &served, &label);
        }
    }
}
