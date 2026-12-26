//! A segment of a rolling `SegmentTimeline` is the same one in every MPD that lists it, whatever
//! number the MPD derives for it (#5252): a scripted packager, played once with `@startNumber`
//! and once without.
//!
//! **Spec:** ISO/IEC 23009-1:2026 5.3.9.5.3 (`$Number$` counts from `@startNumber`, 1 when
//! absent) and 5.3.9.6.1 (`S@t`).

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::Duration;

use crate::common;

use broadcast_core::damage::DamageKind;
use broadcast_core::stage::Instant;
use broadcast_net::failures::Failure;
use common::scenario::{AST_US, UTC_XSDATE};
use common::synth::{MPD_URL, Pool, fnv};
use common::world::{HttpReq, HttpResp, Kind, Origin, Outcome, Sim, World, xs_datetime_ms};
use dash_runtime::client::Output;

const SEG_MS: u64 = 2_000;
const PLAYED_SEGMENTS: u64 = 60;
const SWITCHES: u64 = 10;
const JOINED_AFTER: usize = 210;
const CHANGE_AT: usize = JOINED_AFTER + 25;
const REBASED_MS: u64 = 7_000_000;
const VIDEO: &str = "V";
const AUDIO: &str = "A";
const COARSE: &str = "W";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Media {
    Time,
    Number,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Entries {
    Runs,
    OnePerSegment,
    OpenEnd,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
    None,
    /// Segments of 1.2 s to 2.8 s.
    Varied,
    /// The encoder stops for five segments; the timeline has a gap.
    Pause,
    /// The MPD is answered 503 for four segments.
    MpdOutage,
    /// Every seventh segment is answered 503 four times, until the window has
    /// moved.
    SegmentErrors,
    /// One segment is never served.
    Hole,
    /// The packager counts from 1 again.
    NumbersRestart,
    /// The packager comes back with another `@timescale`.
    Timescale,
    /// The packager comes back with another media time origin and
    /// `@presentationTimeOffset`.
    MediaOrigin,
    /// `S@n` on every run.
    RunNumbers,
    /// Every media time is this many ticks later from here on.
    Later(u64),
    /// Every other MPD states every media time one tick later.
    Jitter,
    /// The media time origin and `@presentationTimeOffset` move by three
    /// segments, so that old times name other segments of the window.
    MediaOriginInWindow,
    /// `Period@start` and `@presentationTimeOffset` move together; the media
    /// times stay.
    PeriodStart,
    /// `Period@start` alone moves, by three segments.
    PeriodStartAlone,
    /// Every seventh segment is answered 425 until the window has moved.
    TooEarly,
    /// `SegmentErrors` with switches between two Representations.
    SwitchErrors,
    /// Segments of 5 s and 0.2 s in turn, stated as in `Jitter`.
    Unequal,
    /// Segment Sequences: `S@k` of 2.
    Sequences,
    /// Two Representations; the coarse clock of the second cannot write the
    /// 2.002 s of a segment exactly.
    TwoClocks,
}

impl Event {
    fn switches(self) -> bool {
        matches!(self, Self::TwoClocks | Self::SwitchErrors)
    }
}

#[derive(Clone, Copy, Debug)]
struct Case {
    media: Media,
    entries: Entries,
    event: Event,
    window: usize,
    refresh_ms: u64,
}

#[derive(Clone, Copy)]
struct Seg {
    start_ms: u64,
    dur_ms: u64,
}

struct Packager {
    case: Case,
    start_number: bool,
    segs: Vec<Seg>,
    pool: Pool,
    names: BTreeMap<String, usize>,
    mpds: u64,
    refused: BTreeMap<String, u32>,
}

impl Packager {
    fn new(case: Case, start_number: bool) -> Self {
        let mut at = 0;
        let segs = (0..JOINED_AFTER + 2 * PLAYED_SEGMENTS as usize)
            .map(|i| {
                if case.event == Event::Pause && i == CHANGE_AT {
                    at += 5 * SEG_MS;
                }
                let dur_ms = match case.event {
                    Event::Varied => 1_200 + (i as u64 * 7 % 5) * 400,
                    Event::Unequal if i.is_multiple_of(2) => 5_000,
                    Event::Unequal => 200,
                    Event::TwoClocks => 2_002,
                    _ => SEG_MS,
                };
                let start_ms = at;
                at += dur_ms;
                Seg { start_ms, dur_ms }
            })
            .collect();
        Self {
            case,
            start_number,
            segs,
            pool: Pool::load(),
            names: BTreeMap::new(),
            mpds: 0,
            refused: BTreeMap::new(),
        }
    }

    fn complete(&self, at_ms: u64) -> usize {
        self.segs
            .partition_point(|s| s.start_ms + s.dur_ms <= at_ms)
    }

    fn changed(&self, at_ms: u64) -> bool {
        self.complete(at_ms) >= CHANGE_AT
    }

    fn number(&self, index: usize, at_ms: u64) -> usize {
        if self.case.event == Event::NumbersRestart && self.changed(at_ms) {
            index + 1 - (CHANGE_AT - self.case.window).min(index)
        } else {
            index + 1
        }
    }

    fn clock(&self, timescale: u64, at_ms: u64) -> (u64, u64) {
        match self.case.event {
            Event::Timescale if self.changed(at_ms) => (1_000, 0),
            Event::MediaOrigin if self.changed(at_ms) => (timescale, REBASED_MS),
            Event::MediaOriginInWindow if self.changed(at_ms) => (timescale, 3 * SEG_MS),
            _ => (timescale, 0),
        }
    }

    fn period_start(&self, at_ms: u64) -> u64 {
        match self.case.event {
            Event::PeriodStart if self.changed(at_ms) => 50 * SEG_MS,
            Event::PeriodStartAlone if self.changed(at_ms) => 3 * SEG_MS,
            _ => 0,
        }
    }

    fn template(
        &mut self,
        rep: &str,
        timescale: u64,
        at_ms: u64,
        first: usize,
        end: usize,
    ) -> String {
        let (timescale, origin) = self.clock(timescale, at_ms);
        let late = match self.case.event {
            Event::Later(ticks) if self.changed(at_ms) => ticks,
            Event::Jitter | Event::Unequal => self.mpds % 2,
            _ => 0,
        };
        let ticks = |ms: u64| (ms * timescale).div_ceil(1_000);
        let time = |ms: u64| ticks(origin + ms) + late;
        for i in first..(end + 20).min(self.segs.len()) {
            let name = match self.case.media {
                Media::Time => time(self.segs[i].start_ms),
                Media::Number if self.start_number || self.case.event == Event::RunNumbers => {
                    self.number(i, at_ms) as u64
                }
                Media::Number => (i - first + 1) as u64,
            };
            self.names.insert(format!("{rep}/{name}"), i);
        }
        let (sequence, sub) = match self.case.event {
            Event::Sequences => (" k=\"2\"", "_$SubNumber$"),
            _ => ("", ""),
        };
        let one_by_one =
            self.case.entries == Entries::OnePerSegment || self.case.event == Event::TwoClocks;
        let mut entries = String::new();
        let mut i = first;
        while i < end {
            let seg = self.segs[i];
            let mut run = 1;
            while !one_by_one
                && i + run < end
                && self.segs[i + run].dur_ms == seg.dur_ms
                && self.segs[i + run].start_ms == seg.start_ms + run as u64 * seg.dur_ms
            {
                run += 1;
            }
            let repeat = if self.case.entries == Entries::OpenEnd && i + run == end {
                "-1".to_owned()
            } else {
                (run - 1).to_string()
            };
            let number = if self.case.event == Event::RunNumbers {
                format!(" n=\"{}\"", self.number(i, at_ms))
            } else {
                String::new()
            };
            entries.push_str(&format!(
                "<S t=\"{}\"{number} d=\"{}\" r=\"{repeat}\"{sequence}/>",
                time(seg.start_ms),
                time(seg.start_ms + seg.dur_ms) - time(seg.start_ms),
            ));
            i += run;
        }
        let number = if self.start_number {
            format!(" startNumber=\"{}\"", self.number(first, at_ms))
        } else {
            String::new()
        };
        let offset = match self.case.event {
            Event::PeriodStartAlone => 0,
            _ => self.period_start(at_ms),
        };
        let media = match self.case.media {
            Media::Time => "$Time$",
            Media::Number => "$Number$",
        };
        format!(
            "<SegmentTemplate timescale=\"{timescale}\" presentationTimeOffset=\"{}\"{number} media=\"seg/$RepresentationID$/{media}{sub}.m4s\" initialization=\"seg/$RepresentationID$/init.mp4\"><SegmentTimeline>{entries}</SegmentTimeline></SegmentTemplate>",
            ticks(origin + offset)
        )
    }

    fn mpd(&mut self, at_ms: u64) -> String {
        let end = self.complete(at_ms);
        let first = end.saturating_sub(self.case.window);
        self.mpds += 1;
        let two = self.case.event.switches();
        let depth = (at_ms - self.segs[first].start_ms) as f64 / 1e3;
        let mut set = |id: u32, kind: &str, codecs: &str, reps: &[(&str, u64)]| {
            let reps: String = reps
                .iter()
                .map(|(rep, timescale)| {
                    format!(
                        "<Representation id=\"{rep}\" codecs=\"{codecs}\" bandwidth=\"62440\">{}</Representation>",
                        self.template(rep, *timescale, at_ms, first, end)
                    )
                })
                .collect();
            format!(
                "<AdaptationSet id=\"{id}\" contentType=\"{kind}\" mimeType=\"{kind}/mp4\" segmentAlignment=\"true\" startWithSAP=\"1\">{reps}</AdaptationSet>"
            )
        };
        let video: &[(&str, u64)] = match two {
            true => &[(VIDEO, 90_000), (COARSE, 50)],
            false => &[(VIDEO, 90_000)],
        };
        let sets = set(0, "video", "avc1.4d400d", video)
            + &set(1, "audio", "mp4a.40.2", &[(AUDIO, 48_000)]);
        format!(
            "<?xml version=\"1.0\"?><MPD xmlns=\"urn:mpeg:dash:schema:mpd:2011\" profiles=\"urn:mpeg:dash:profile:isoff-live:2011\" type=\"dynamic\" availabilityStartTime=\"{}\" publishTime=\"{}\" minimumUpdatePeriod=\"PT{}S\" timeShiftBufferDepth=\"PT{depth}S\" suggestedPresentationDelay=\"PT6S\" minBufferTime=\"PT2S\" maxSegmentDuration=\"PT3S\"><Period id=\"P0\" start=\"PT{}S\">{sets}</Period><UTCTiming schemeIdUri=\"urn:mpeg:dash:utc:http-xsdate:2014\" value=\"{UTC_XSDATE}\"/></MPD>",
            xs_datetime_ms(AST_US),
            xs_datetime_ms(AST_US + at_ms as i64 * 1_000),
            self.case.refresh_ms as f64 / 1e3,
            self.period_start(at_ms) as f64 / 1e3,
        )
    }
}

impl Origin for Packager {
    fn serve(&mut self, at_utc_us: i64, req: &HttpReq) -> Outcome {
        let at_ms = ((at_utc_us - AST_US) / 1_000) as u64;
        if req.url == UTC_XSDATE {
            return Outcome::Resp(HttpResp::ok(xs_datetime_ms(at_utc_us).into_bytes()));
        }
        if req.url == MPD_URL {
            let out = self.case.event == Event::MpdOutage
                && self.changed(at_ms)
                && at_ms < self.segs[CHANGE_AT + 4].start_ms;
            if out {
                return Outcome::Resp(HttpResp::status(503));
            }
            return Outcome::Resp(HttpResp::ok(self.mpd(at_ms).into_bytes()));
        }
        let mut parts = req.url.rsplit('/');
        let (Some(file), Some(rep)) = (parts.next(), parts.next()) else {
            return Outcome::Fail(Failure::Transport);
        };
        let (init, pool) = if rep != AUDIO {
            (&self.pool.video_init, &self.pool.video)
        } else {
            (&self.pool.audio_init, &self.pool.audio)
        };
        if file == "init.mp4" {
            return Outcome::Resp(HttpResp::ok(init.clone()));
        }
        let file = file.trim_end_matches(".m4s");
        let (name, sub) = file.split_once('_').unwrap_or((file, "0"));
        let index = self
            .names
            .get(&format!("{rep}/{name}"))
            .copied()
            .filter(|i| *i < self.complete(at_ms))
            .filter(|i| self.case.event != Event::Hole || *i != CHANGE_AT);
        let Some(index) = index else {
            return Outcome::Resp(HttpResp::status(404));
        };
        let refusal = match self.case.event {
            Event::SegmentErrors | Event::SwitchErrors => Some(503),
            Event::TooEarly => Some(425),
            _ => None,
        };
        if let Some(status) = refusal
            && index.is_multiple_of(7)
            && {
                let times = self.refused.entry(format!("{rep}/{index}")).or_default();
                *times += 1;
                *times <= 4
            }
        {
            return Outcome::Resp(HttpResp::status(status));
        }
        let mut answer = HttpResp::ok(pool[index % pool.len()].clone());
        let partials = 1 + usize::from(self.case.event == Event::Sequences);
        let sub: usize = sub.parse().expect("a sub-number");
        answer.last_modified = Some((index * partials + sub).to_string());
        Outcome::Resp(answer)
    }
}

/// What the host got, segments by their position in the script.
#[derive(Debug, PartialEq, Eq)]
struct Played {
    video: Vec<usize>,
    audio: Vec<usize>,
    samples: BTreeMap<u32, usize>,
    discontinuities: usize,
    losses: usize,
    errors: usize,
    fatal: bool,
    mpds: usize,
    names: Vec<u64>,
}

fn sim_of(case: Case, start_number: bool, joined_after: usize) -> Sim {
    let origin = Packager::new(case, start_number);
    let joined = origin.segs[joined_after].start_ms;
    let world = World::new(AST_US + joined as i64 * 1_000 + 120_000);
    Sim::new(
        MPD_URL,
        test_harness::dash::dash_config(),
        test_harness::dash::pull_limits(),
        world,
        Box::new(origin),
    )
}

fn play(case: Case, start_number: bool) -> Played {
    let mut sim = sim_of(case, start_number, JOINED_AFTER);
    let served: Rc<RefCell<Vec<(String, usize)>>> = Rc::default();
    let log = served.clone();
    sim.post = Some(Box::new(move |req, kind, _, answer| {
        if let (Kind::Segment, Outcome::Resp(r)) = (kind, &answer)
            && let Some(index) = r.last_modified.as_ref().and_then(|i| i.parse().ok())
        {
            log.borrow_mut().push((req.url.clone(), index));
        }
        answer
    }));
    if case.event.switches() {
        for switch in 1..=SWITCHES {
            sim.run_for(PLAYED_SEGMENTS * SEG_MS * 1_000 / SWITCHES);
            sim.client
                .select_representation(switch as usize % 2)
                .expect("the other Representation");
        }
    } else {
        sim.run_for(PLAYED_SEGMENTS * SEG_MS * 1_000);
    }
    let mut left = served.borrow().clone();
    let (mut video, mut audio) = (Vec::new(), Vec::new());
    for url in &sim.accepted_segments {
        let at = left
            .iter()
            .position(|(u, _)| u == url)
            .expect("an accepted segment was served");
        let (_, index) = left.remove(at);
        if url.contains(&format!("/{AUDIO}/")) {
            audio.push(index);
        } else {
            video.push(index);
        }
    }
    video.sort_unstable();
    audio.sort_unstable();
    Played {
        video,
        audio,
        samples: sim.samples_per_track(),
        discontinuities: sim.count(|o| matches!(o, Output::Discontinuity)),
        losses: sim.count(|o| matches!(o, Output::SegmentLost { .. })),
        errors: sim.errors.len(),
        fatal: sim.fatal().is_some(),
        mpds: sim.requests(Kind::Mpd).len(),
        names: sim
            .requests(Kind::Segment)
            .iter()
            .filter(|l| l.url.contains(&format!("/{VIDEO}/")))
            .filter_map(|l| {
                let file = l.url.rsplit('/').next()?;
                file.strip_suffix(".m4s")?.parse().ok()
            })
            .collect(),
    }
}

fn lost(indices: &[usize]) -> usize {
    indices
        .windows(2)
        .map(|w| (w[1] - w[0]).saturating_sub(1))
        .sum()
}

fn repeated(indices: &[usize]) -> usize {
    indices.windows(2).filter(|w| w[1] == w[0]).count()
}

const EVENTS: [Event; 16] = [
    Event::None,
    Event::Varied,
    Event::Pause,
    Event::MpdOutage,
    Event::SegmentErrors,
    Event::Hole,
    Event::NumbersRestart,
    Event::Timescale,
    Event::MediaOrigin,
    Event::RunNumbers,
    Event::Later(1),
    Event::Jitter,
    Event::MediaOriginInWindow,
    Event::PeriodStart,
    Event::Unequal,
    Event::TwoClocks,
];

fn assert_whole(what: &str, p: &Played, missing: usize) {
    assert!(!p.fatal, "{what}: {p:?}");
    assert_eq!(p.errors, 0, "{what}: {p:?}");
    for (kind, indices) in [(VIDEO, &p.video), (AUDIO, &p.audio)] {
        assert_eq!(lost(indices), missing, "{what} {kind}: lost, {indices:?}");
        assert_eq!(repeated(indices), 0, "{what} {kind}: repeated, {indices:?}");
        assert!(
            indices.len() + missing + 7 > PLAYED_SEGMENTS as usize,
            "{what} {kind}: only {} played",
            indices.len()
        );
    }
}

#[test]
fn a_rolling_timeline_without_start_number_plays_as_with_it() {
    for (entries, event) in [
        (Entries::Runs, Event::None),
        (Entries::OpenEnd, Event::None),
        (Entries::OnePerSegment, Event::None),
    ] {
        for window in [2, 8, 200] {
            for refresh_ms in [SEG_MS / 2, 2 * SEG_MS, 10 * SEG_MS] {
                let case = Case {
                    media: Media::Time,
                    entries,
                    event,
                    window,
                    refresh_ms,
                };
                let without = play(case, false);
                assert_whole(&format!("{case:?}"), &without, 0);
                assert_eq!(without, play(case, true), "{case:?}");
            }
        }
    }
}

#[test]
fn what_happens_to_a_packager_costs_the_same_with_and_without_start_number() {
    for (event, missing) in [
        (Event::Pause, 0),
        (Event::MpdOutage, 0),
        (Event::SegmentErrors, 0),
        (Event::Hole, 1),
        (Event::NumbersRestart, 0),
        (Event::Timescale, 0),
        (Event::MediaOrigin, 0),
        (Event::RunNumbers, 0),
        (Event::Later(1), 0),
        (Event::Later(900), 0),
        (Event::Jitter, 0),
        (Event::MediaOriginInWindow, 0),
        (Event::PeriodStart, 0),
        (Event::PeriodStartAlone, 0),
        (Event::TooEarly, 0),
        (Event::SwitchErrors, 0),
        (Event::TwoClocks, 0),
    ] {
        let case = Case {
            media: Media::Time,
            entries: Entries::Runs,
            event,
            window: 8,
            refresh_ms: SEG_MS,
        };
        let without = play(case, false);
        assert_whole(&format!("{case:?}"), &without, missing);
        assert_eq!(without, play(case, true), "{case:?}");
    }
}

#[test]
fn segments_of_varied_length_play_as_with_start_number() {
    let case = Case {
        media: Media::Time,
        entries: Entries::Runs,
        event: Event::Varied,
        window: 8,
        refresh_ms: 2 * SEG_MS,
    };
    let without = play(case, false);
    assert_whole(&format!("{case:?}"), &without, 0);
    assert_eq!(without, play(case, true));
}

/// A short segment after a long one is another segment, however inexact the times.
#[test]
fn a_short_segment_after_a_long_one_is_played() {
    let case = Case {
        media: Media::Time,
        entries: Entries::Runs,
        event: Event::Unequal,
        window: 12,
        refresh_ms: SEG_MS,
    };
    for start_number in [true, false] {
        let played = play(case, start_number);
        assert_eq!((played.errors, played.fatal), (0, false), "{played:?}");
        for indices in [&played.video, &played.audio] {
            assert!(indices.len() > 40, "{indices:?}");
            assert_eq!((lost(indices), repeated(indices)), (0, 0), "{indices:?}");
        }
    }
}

/// `$Number$` counts Partial Segments while `@startNumber` counts Sequences (5.3.9.7.2).
#[test]
fn live_segment_sequences_play_on() {
    let case = Case {
        media: Media::Number,
        entries: Entries::Runs,
        event: Event::Sequences,
        window: 8,
        refresh_ms: SEG_MS,
    };
    for start_number in [true, false] {
        let played = play(case, start_number);
        assert_whole("sequences", &played, 0);
        assert!(played.video.len() as u64 >= 2 * PLAYED_SEGMENTS);
    }
}

/// The number in the URL of a request sent again is the one the MPD held by then gives.
#[test]
fn a_number_without_start_number_is_looked_up_again_for_a_retry() {
    for event in [Event::SegmentErrors, Event::TooEarly, Event::SwitchErrors] {
        let case = Case {
            media: Media::Number,
            entries: Entries::Runs,
            event,
            window: 8,
            refresh_ms: SEG_MS / 2,
        };
        assert_whole(&format!("{event:?}"), &play(case, false), 0);
    }
}

/// Once the missing segment has left the window, the number it had names another one.
#[test]
fn a_missing_segment_that_left_the_window_is_lost_not_replaced() {
    for media in [Media::Number, Media::Time] {
        for window in [2, 3, 5] {
            let case = Case {
                media,
                entries: Entries::Runs,
                event: Event::Hole,
                window,
                refresh_ms: SEG_MS / 2,
            };
            for start_number in [true, false] {
                let played = play(case, start_number);
                for indices in [&played.video, &played.audio] {
                    assert!(lost(indices) >= 1, "{case:?} {played:?}");
                    assert_eq!(repeated(indices), 0, "{case:?} {played:?}");
                }
                assert!(!played.video.contains(&CHANGE_AT));
            }
        }
    }
}

/// 5.3.9.5.3: without `@startNumber` the first segment listed is number 1, so the URL says where
/// in the current MPD the segment stands.
#[test]
fn a_number_template_without_start_number_counts_from_one_in_every_mpd() {
    let case = Case {
        media: Media::Number,
        entries: Entries::Runs,
        event: Event::None,
        window: 8,
        refresh_ms: SEG_MS,
    };
    let without = play(case, false);
    assert_whole(&format!("{case:?}"), &without, 0);
    assert!(
        without.names.iter().all(|n| (1..=8).contains(n)),
        "{:?}",
        without.names
    );
    assert_eq!(without.video, play(case, true).video);
}

/// A long window, so that the new numbers are ones already played.
#[test]
fn numbers_that_start_again_from_one_are_new_segments() {
    let case = Case {
        media: Media::Number,
        entries: Entries::Runs,
        event: Event::NumbersRestart,
        window: 200,
        refresh_ms: SEG_MS,
    };
    assert_whole(&format!("{case:?}"), &play(case, true), 0);
}

/// The same gap stands at another place in the list once the window has moved.
#[test]
fn a_gap_is_reported_once_however_the_window_moves() {
    let case = Case {
        media: Media::Time,
        entries: Entries::Runs,
        event: Event::Pause,
        window: 20,
        refresh_ms: SEG_MS,
    };
    for start_number in [true, false] {
        let mut sim = sim_of(case, start_number, CHANGE_AT + 4);
        sim.run_for(6 * SEG_MS * 1_000);
        let behind = sim.world.true_utc() - AST_US - 5 * SEG_MS as i64 * 1_000;
        let now = Instant::from_micros(sim.world.mono());
        sim.client
            .seek_to(Duration::from_micros(behind as u64), now)
            .expect("a seek inside the window");
        sim.run_for(6 * SEG_MS * 1_000);
        let gaps = sim
            .count(|o| matches!(o, Output::Damage(d) if d.kind() == DamageKind::TimelineRepaired));
        assert_eq!(gaps, 2, "one for video and one for audio");
    }
}

#[test]
#[ignore = "prints one line per case, to compare two revisions"]
fn table() {
    for media in [Media::Time, Media::Number] {
        for event in EVENTS {
            for entries in [Entries::Runs, Entries::OnePerSegment, Entries::OpenEnd] {
                if entries == Entries::OpenEnd && matches!(event, Event::Varied | Event::Pause) {
                    continue;
                }
                for window in [2, 3, 5, 8, 20, 200] {
                    for refresh_ms in [1_000, 2_000, 4_000, 10_000, 20_000] {
                        let case = Case {
                            media,
                            entries,
                            event,
                            window,
                            refresh_ms,
                        };
                        for start_number in [true, false] {
                            let p = play(case, start_number);
                            println!(
                                "{media:?} {event:?} {entries:?} w{window} r{refresh_ms} sn={start_number} | v {} lost {} rep {} | a {} lost {} rep {} | disc {} loss {} err {} fatal {} mpd {} {:016x}",
                                p.video.len(),
                                lost(&p.video),
                                repeated(&p.video),
                                p.audio.len(),
                                lost(&p.audio),
                                repeated(&p.audio),
                                p.discontinuities,
                                p.losses,
                                p.errors,
                                p.fatal,
                                p.mpds,
                                fnv(format!("{p:?}").as_bytes()),
                            );
                        }
                    }
                }
            }
        }
    }
}
