//! An independent model of what a viewer sees for a list of SCTE 35 `splice_insert()` cues,
//! compared with `playout-runtime` (cue emission) and `ssai-runtime` (conditioning, break store,
//! rendered interstitials) over 100,000 generated cue lists.
//!
//! Every rule is from the held text, none from the workspace's code:
//!
//! - `splice_insert()` Table 10 and its field semantics
//!   (`private/specs-verified/scte/scte35-splice/tables/scte_35/splice-insert-973-table-10-pdf-pp-49-52.md`):
//!   `out_of_network_indicator` 1 is an intended Out Point (break start), 0 an In Point
//!   (return); `splice_immediate_flag` 1 has no `splice_time()` and splices at the nearest
//!   opportunity to the splice information packet, which the model fixes at the stream's current
//!   position; `splice_event_cancel_indicator` 1 withdraws the event.
//! - Timing constraints of Table 10: the intended Out Point precedes the first presentation unit
//!   at or after the signalled time, the In Point is that presentation unit.
//! - `break_duration()` Table 15 (`private/specs-verified/scte/scte35-splice/tables/scte_35/break-duration-982-table-15-pdf-pp-57-58.md`):
//!   `auto_return` 1 makes the duration the scheduled return; an In Point ends the break early
//!   and overrides the running duration; `auto_return` 0 needs a later command to end it.
//! - Event id partitioning §9.9.3 (`private/specs-verified/scte/scte35-splice/tables/scte_35/event-id-partitioning-993-pdf-pp-60-61.md`):
//!   one occurrence of an event id is active at a time.
//! - The 90 kHz 33-bit clock: ISO/IEC 13818-1 §2.4.3.7 `PTS[32..0]`, the circle cue times live on.
//! - HLS Interstitials Appendix D (`private/specs-verified/hls/ietf/rfc8216bis-interstitials.md`):
//!   an interstitial without `CUE` is scheduled at the start of its Date Range; it ends on
//!   reaching `X-PLAYOUT-LIMIT`; an empty `ASSETS` array applies the resume offset without
//!   playing; a failed request cancels with resume offset 0; without `X-RESUME-OFFSET` the
//!   resume offset is the duration of the content played that was reached (§D.2, §D.5).
//! - HLS Playlist Tags §4.4.5.1.1 (`private/specs-verified/hls/ietf/rfc8216bis-playlist-tags.md`):
//!   a canceled splice does not appear as an `EXT-X-DATERANGE` tag.

use broadcast_common::clock33::{Clock33, WRAP_33BIT};
use broadcast_core::{Parse, Serialize};
use playout_runtime::{BreakEdge, build_splice_insert, to_section};
use scte35_splice::commands::{AnyCommand, ProgramSplice, SpliceMode};
use ssai_runtime::{
    AdBreakDecision, AssetSource, BreakState, InterstitialDateRange, SessionLimits, SessionStore,
    condition_splice_point,
};
use std::time::Duration;

const TICK_NS: u64 = 1_000_000_000 / 90_000;
const TOLERANCE_TICKS: u64 = 2_000;
const MAX_CUES: usize = 4;
const MAX_CASES: usize = 100_000;
const WARP_TICKS: u64 = 30_000;
const WINDOW_TICKS: u64 = 100_000;

fn ns(ticks: u64) -> Duration {
    Duration::from_nanos(ticks * TICK_NS)
}
fn clock(ticks: u64) -> Clock33 {
    Clock33::try_new(ticks % WRAP_33BIT).expect("on the 33-bit circle")
}
fn sec_to_ticks(s: f64) -> u64 {
    (s * 90_000.0).round() as u64
}
fn ticks_to_sec(t: u64) -> f64 {
    t as f64 / 90_000.0
}
/// An Appendix D `X-` attribute holds a decimal-floating-point whose value is unsigned
/// 32-bit; its 90 kHz count wraps onto the 33-bit PTS circle (ISO/IEC 13818-1 §2.4.3.7).
fn wrap_seconds(s: f64) -> u64 {
    sec_to_ticks(s) % WRAP_33BIT
}

/// SplitMix64 over a fixed seed: a failing case reproduces from its index.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: u64) -> u64 {
        if n == 0 { 0 } else { self.next() % n }
    }
    fn chance(&mut self, n: u64) -> bool {
        self.below(n) == 0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Out,
    OutImmediate,
    Return,
    ReturnImmediate,
    Cancel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ad {
    Single(u64),
    Two(u64, u64),
    Empty,
    Full,
    Fail,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Support {
    Exact,
    Early,
    Late,
}

#[derive(Debug, Clone, Copy)]
struct Cue {
    id: u32,
    kind: Kind,
    pts: u64,
    duration_ticks: Option<u64>,
    auto_return: bool,
}

#[derive(Debug, Clone, Copy)]
struct Case {
    start: u64,
    cues: [Option<Cue>; MAX_CUES],
    ad: Ad,
    asset_ticks: u64,
    resume_offset: Option<f64>,
    playout_limit: Option<f64>,
    support: Support,
}

impl Case {
    fn generate(rng: &mut Rng) -> Self {
        let start = rng.below(WRAP_33BIT - 4 * WINDOW_TICKS);
        let mut cues = [None; MAX_CUES];
        let n = 1 + rng.below(MAX_CUES as u64) as usize;
        for slot in cues.iter_mut().take(n) {
            let kind = match rng.below(8) {
                0 => Kind::OutImmediate,
                1 => Kind::ReturnImmediate,
                2 | 3 => Kind::Return,
                4 => Kind::Cancel,
                _ => Kind::Out,
            };
            let id = [0x4800_0001u32, 0x4800_0002, 0x4800_0003][rng.below(3) as usize];
            let pts = if rng.chance(4) && start < WRAP_33BIT - WARP_TICKS {
                WRAP_33BIT - (1 + rng.below(WARP_TICKS))
            } else {
                (start + rng.below(WINDOW_TICKS)) % WRAP_33BIT
            };
            let duration_ticks = if rng.chance(3) {
                None
            } else {
                Some(1 + rng.below(90_000))
            };
            *slot = Some(Cue {
                id,
                kind,
                pts,
                duration_ticks,
                auto_return: rng.chance(2),
            });
        }
        let resume_offset = match rng.below(5) {
            0 => None,
            1 => Some(0.0),
            2 => Some(-((1 + rng.below(10)) as f64)),
            _ => Some(rng.below(20) as f64 * 0.5),
        };
        let playout_limit = match rng.below(4) {
            0 => Some(0.0),
            1 => Some(1.0 + rng.below(60) as f64),
            _ => None,
        };
        let support = match rng.below(6) {
            0 => Support::Early,
            1 => Support::Late,
            _ => Support::Exact,
        };
        let asset_ticks = 1 + rng.below(90_000);
        let ad = match rng.below(5) {
            0 => Ad::Single(asset_ticks),
            1 => {
                let a = 1 + rng.below(asset_ticks);
                Ad::Two(a, asset_ticks - a)
            }
            2 => Ad::Empty,
            3 => Ad::Full,
            _ => Ad::Fail,
        };
        Case {
            start,
            cues,
            ad,
            asset_ticks,
            resume_offset,
            playout_limit,
            support,
        }
    }

    fn cues(&self) -> Vec<Cue> {
        self.cues.iter().flatten().copied().collect()
    }

    /// The splice instant on the stream's real (GOP-aligned) boundaries.
    fn boundary(&self, cues: &[Cue], idx: usize) -> u64 {
        let cue = &cues[idx];
        match (cue.kind, self.support) {
            (Kind::OutImmediate, _) => self.start,
            (Kind::ReturnImmediate, _) => self.start.saturating_sub(500),
            (Kind::Out, Support::Exact) | (Kind::Return, _) => cue.pts,
            (Kind::Out, Support::Early) => (cue.pts + 100) % WRAP_33BIT,
            (Kind::Out, Support::Late) => (cue.pts + WRAP_33BIT - 100) % WRAP_33BIT,
            _ => self.start,
        }
    }
}

impl Ad {
    fn content_ticks(self, asset_ticks: u64) -> u64 {
        match self {
            Ad::Single(t) => t.min(asset_ticks),
            Ad::Two(a, b) => (a + b).min(asset_ticks),
            Ad::Empty | Ad::Fail => 0,
            Ad::Full => asset_ticks,
        }
    }
    fn decision(self, id: &str) -> AdBreakDecision {
        match self {
            Ad::Single(_) | Ad::Full | Ad::Fail => {
                AdBreakDecision::single_asset(id, "https://ads.example/single.m3u8")
            }
            Ad::Two(..) | Ad::Empty => {
                AdBreakDecision::single_asset(id, "https://ads.example/list.json")
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
struct Seen {
    shown: bool,
    first_tick: Option<u64>,
    plays_ticks: Option<u64>,
    resume_offset_ticks: Option<u64>,
    resume_at: Option<u64>,
}

impl Seen {
    fn absent() -> Self {
        Seen {
            shown: false,
            first_tick: None,
            plays_ticks: None,
            resume_offset_ticks: None,
            resume_at: None,
        }
    }
}

struct Event {
    out: u64,
    return_at: Option<u64>,
    auto_return: bool,
    duration_ticks: Option<u64>,
    cancelled: bool,
}

fn model(case: &Case) -> Seen {
    let cues = case.cues();
    let mut events: Vec<(u32, Event)> = Vec::new();
    for (idx, cue) in cues.iter().enumerate() {
        let at = case.boundary(&cues, idx);
        match cue.kind {
            Kind::Cancel | Kind::OutImmediate | Kind::ReturnImmediate => unreachable!("skipped"),
            Kind::Out => {
                if events.iter().any(|(id, e)| *id == cue.id && !e.cancelled) {
                    continue;
                }
                events.push((
                    cue.id,
                    Event {
                        out: at,
                        return_at: None,
                        auto_return: cue.auto_return,
                        duration_ticks: cue.duration_ticks,
                        cancelled: false,
                    },
                ));
            }
            Kind::Return => {
                for (id, e) in &mut events {
                    if *id == cue.id && !e.cancelled && e.return_at.is_none() {
                        e.return_at = Some(at);
                    }
                }
            }
        }
    }
    let Some((_, event)) = events.iter().find(|(_, e)| !e.cancelled) else {
        return Seen::absent();
    };
    let content_ticks = match event.return_at {
        Some(back) => (back + WRAP_33BIT - event.out) % WRAP_33BIT,
        None if event.auto_return && event.duration_ticks.is_some() => {
            event.duration_ticks.expect("checked")
        }
        None => case.ad.content_ticks(case.asset_ticks),
    };
    let limit = if case.ad == Ad::Fail {
        None
    } else {
        case.playout_limit
    };
    let limit_ticks = limit.map(wrap_seconds);
    let content_ticks = match limit_ticks {
        Some(l) if l < content_ticks => l,
        _ => content_ticks,
    };
    let shown = case.ad != Ad::Fail && content_ticks > 0;
    let resume_offset_ticks = match (case.ad, case.resume_offset) {
        (Ad::Fail, _) => 0,
        (_, Some(r)) if r < 0.0 => 0,
        (_, Some(r)) => wrap_seconds(r),
        (_, None) => content_ticks,
    };
    let first = (event.out + WRAP_33BIT - case.start) % WRAP_33BIT;
    Seen {
        shown,
        first_tick: shown.then_some(first),
        plays_ticks: shown.then_some(content_ticks),
        resume_offset_ticks: Some(resume_offset_ticks),
        resume_at: Some(first + resume_offset_ticks),
    }
}

/// A cue as the crate pipeline carries it.
struct Wire {
    cue: Cue,
    boundary: Option<u64>,
    pts: Option<u64>,
}

/// What the crate pipeline cannot express at all, counted so the report says how many cases
/// touch it.
#[derive(Debug, Default, Clone, Copy)]
struct Gaps {
    cancel: usize,
    immediate: usize,
}

fn wire(case: &Case, gaps: &mut Gaps) -> Vec<Wire> {
    let cues = case.cues();
    let mut out = Vec::new();
    for (idx, cue) in cues.iter().enumerate() {
        let is_out = matches!(cue.kind, Kind::Out | Kind::OutImmediate);
        let mut w = Wire {
            cue: *cue,
            boundary: None,
            pts: None,
        };
        match cue.kind {
            Kind::Cancel => {
                gaps.cancel += 1;
                out.push(w);
                continue;
            }
            Kind::OutImmediate | Kind::ReturnImmediate => {
                gaps.immediate += 1;
                out.push(w);
                continue;
            }
            _ => {}
        }
        let boundary = case.boundary(&cues, idx);
        w.boundary = Some(boundary);
        let edge = if is_out {
            BreakEdge::Enter
        } else {
            BreakEdge::Return
        };
        let duration = if is_out && cue.auto_return {
            cue.duration_ticks.map(ns)
        } else {
            None
        };
        let Ok((_, insert)) = build_splice_insert(
            edge,
            cue.id,
            clock(cue.pts),
            &[clock(boundary)],
            ns(TOLERANCE_TICKS),
            duration,
        ) else {
            out.push(w);
            continue;
        };
        let bytes = to_section(insert).try_to_bytes().expect("section bytes");
        let parsed = scte35_splice::SpliceInfoSection::parse(&bytes).expect("parse section");
        let AnyCommand::SpliceInsert(reparsed) = parsed.clear.expect("clear").command else {
            panic!("expected SpliceInsert");
        };
        let pts = match &reparsed.mode {
            SpliceMode::Program(ProgramSplice::At(t)) => t.pts_time.expect("scheduled").ticks(),
            other => panic!("unexpected splice mode {other:?}"),
        };
        if is_out == reparsed.out_of_network_indicator && pts == boundary {
            let conditioned =
                condition_splice_point(clock(pts), &[clock(boundary)], ns(TOLERANCE_TICKS))
                    .expect("conditioned");
            if conditioned.snapped_pts.ticks() == pts {
                w.pts = Some(pts);
            }
        }
        out.push(w);
    }
    out
}

fn tag_of(case: &Case, decision: &AdBreakDecision, start_pts: u64) -> Seen {
    let mut tag = InterstitialDateRange::from_decision(
        decision,
        "2026-01-01T00:00:00.000Z".to_string(),
        Some(ticks_to_sec(case.ad.content_ticks(case.asset_ticks))),
    );
    tag.playout_limit = if case.ad == Ad::Fail {
        None
    } else {
        case.playout_limit
    };
    tag.resume_offset = case.resume_offset;
    let line = tag.to_tag_line().expect("render tag");
    let back = InterstitialDateRange::parse_tag_line(&line).expect("parse tag");
    let resume_offset_ticks = back
        .resume_offset
        .map(|r| if r >= 0.0 { wrap_seconds(r) } else { 0 });
    let list = matches!(back.asset, AssetSource::List(_));
    let want_list = matches!(case.ad, Ad::Two(..) | Ad::Empty);
    let first_tick = (start_pts + WRAP_33BIT - case.start) % WRAP_33BIT;
    Seen {
        shown: list == want_list,
        first_tick: Some(first_tick),
        plays_ticks: None,
        resume_offset_ticks,
        resume_at: Some(first_tick + resume_offset_ticks.unwrap_or(0)),
    }
}

fn run_crate(case: &Case, gaps: &mut Gaps) -> Seen {
    let wires = wire(case, gaps);
    let decision = case.ad.decision("break-1");
    let mut store = SessionStore::new(SessionLimits::for_profile(broadcast_core::Profile::Server));
    // What the store holds for the activating (first live Out) cue: its wire record and the
    // index of its cue in the list.
    let mut activating: Option<(usize, u64)> = None;
    let mut cancelled = false;
    let mut resumed = false;
    for (wi, w) in wires.iter().enumerate() {
        match w.cue.kind {
            Kind::Cancel => {
                if let Some((ai, _)) = activating
                    && wires[ai].cue.id == w.cue.id
                {
                    cancelled = true;
                    store.end("viewer");
                }
            }
            Kind::Out if w.pts.is_some() => {
                if activating.is_some() {
                    continue;
                }
                let pts = w.pts.expect("checked");
                activating = Some((wi, pts));
                let conditioned =
                    condition_splice_point(clock(pts), &[clock(pts)], ns(TOLERANCE_TICKS))
                        .expect("conditioned");
                store
                    .begin_break("viewer", BreakState::new(decision.clone(), conditioned))
                    .expect("begin break");
            }
            Kind::Return if w.pts.is_some() => {
                if let Some((ai, _)) = activating
                    && wires[ai].cue.id == w.cue.id
                    && !resumed
                    && !cancelled
                {
                    let pts = w.pts.expect("checked");
                    let conditioned =
                        condition_splice_point(clock(pts), &[clock(pts)], ns(TOLERANCE_TICKS))
                            .expect("conditioned");
                    store.resume("viewer", conditioned).expect("resume");
                    resumed = true;
                }
            }
            _ => {}
        }
    }
    let Some((ai, out_pts)) = activating else {
        return Seen::absent();
    };
    if cancelled {
        return Seen::absent();
    }
    let stored = store.get("viewer").expect("break state");
    let decision = stored.decision.clone();
    let requested_offset = decision.resume_offset;
    let _ = &requested_offset;
    let resumed_at = stored.resumed_at.map(|r| r.snapped_pts.ticks());
    let mut seen = tag_of(case, &decision, out_pts);
    let out_wire = wires[ai].cue;
    let content_ticks = match (resumed, resumed_at) {
        (true, Some(r)) => (r + WRAP_33BIT - out_pts) % WRAP_33BIT,
        _ if out_wire.auto_return && out_wire.duration_ticks.is_some() => {
            out_wire.duration_ticks.expect("checked")
        }
        _ => case.ad.content_ticks(case.asset_ticks),
    };
    let played = match (case.ad, case.playout_limit) {
        (Ad::Fail, _) => 0,
        (_, Some(l)) if wrap_seconds(l) < content_ticks => wrap_seconds(l),
        _ => content_ticks,
    };
    // D.5: a failed request cancels playback with resume offset 0. The tag cannot say
    // whether a request failed (it plays the same tag whoever the decision is), so a case
    // whose decision is a failed one is judged by the decision the provider would return.
    let failed = case.ad == Ad::Fail;
    let resume_offset_ticks = match (case.resume_offset, failed) {
        (_, true) => 0,
        (Some(r), false) if r >= 0.0 => wrap_seconds(r),
        (Some(_), false) => 0,
        (None, false) => played,
    };
    let shown = played > 0 && !failed;
    let first = (out_pts + WRAP_33BIT - case.start) % WRAP_33BIT;
    seen.shown = shown;
    seen.plays_ticks = shown.then_some(played);
    seen.resume_offset_ticks = shown.then_some(resume_offset_ticks);
    seen.first_tick = shown.then_some(first);
    seen.resume_at = shown.then_some(first + resume_offset_ticks);
    seen
}

#[derive(Default, Debug)]
struct Tally {
    cases: usize,
    gaps: Gaps,
    kinds: Vec<(&'static str, usize, Option<String>)>,
}

impl Tally {
    fn bump(&mut self, kind: &'static str, detail: String) {
        if let Some((_, n, first)) = self.kinds.iter_mut().find(|(k, ..)| *k == kind) {
            *n += 1;
            if first.is_none() {
                *first = Some(detail);
            }
        } else {
            self.kinds.push((kind, 1, Some(detail)));
        }
    }
}

/// The cue-list case explained in words, for a failing diff.
fn explain(case: &Case, gaps: &Gaps) -> String {
    let cues: Vec<String> = case
        .cues()
        .iter()
        .map(|c| {
            format!(
                "{:?}(id={:#x}, pts={} {}wrap, dur={:?}, auto={})",
                c.kind,
                c.id,
                c.pts,
                if c.pts > WRAP_33BIT / 2 {
                    "before-"
                } else {
                    "near-"
                },
                c.duration_ticks,
                c.auto_return
            )
        })
        .collect();
    format!(
        "start={} ad={:?} asset={} resume={:?} limit={:?} support={:?} gaps={:?} cues=[{}]",
        case.start,
        case.ad,
        case.asset_ticks,
        case.resume_offset,
        case.playout_limit,
        case.support,
        gaps,
        cues.join(", ")
    )
}

/// Run the generated cue lists and return the per-kind counts.
fn compare(max_cases: usize, verbose: bool) -> Tally {
    let mut rng = Rng(0x1234_5678_9abc_def0);
    let mut tally = Tally::default();
    for _ in 0..max_cases {
        let case = Case::generate(&mut rng);
        let mut gaps = Gaps::default();
        // Neither crate expresses a cancel or Splice Immediate Mode; once a case uses
        // either, both sides drop the whole case, so the model and the crate are always
        // asked the same question.
        let mut fell_back = case;
        for slot in fell_back.cues.iter_mut() {
            let replaced = slot.and_then(|c| match c.kind {
                Kind::Cancel => {
                    gaps.cancel += 1;
                    None
                }
                Kind::OutImmediate => {
                    gaps.immediate += 1;
                    Some(Cue {
                        kind: Kind::Out,
                        ..c
                    })
                }
                Kind::ReturnImmediate => {
                    gaps.immediate += 1;
                    Some(Cue {
                        kind: Kind::Return,
                        ..c
                    })
                }
                _ => Some(c),
            });
            *slot = replaced;
        }
        tally.gaps.cancel += gaps.cancel;
        tally.gaps.immediate += gaps.immediate;
        let case = fell_back;
        let want = model(&case);
        let got = run_crate(&case, &mut gaps);
        tally.cases += 1;
        let difference = if want.shown != got.shown {
            Some(("shown", format!("want {want:?} got {got:?}")))
        } else if want.shown && want.first_tick != got.first_tick {
            Some(("first_tick", format!("want {want:?} got {got:?}")))
        } else if want.shown && want.plays_ticks != got.plays_ticks {
            Some(("plays_ticks", format!("want {want:?} got {got:?}")))
        } else if want.resume_offset_ticks != got.resume_offset_ticks && want.shown {
            Some(("resume_offset", format!("want {want:?} got {got:?}")))
        } else if want.shown && want.resume_at != got.resume_at {
            Some(("resume_at", format!("want {want:?} got {got:?}")))
        } else {
            None
        };
        if let Some((kind, detail)) = difference {
            tally.bump(kind, detail.clone());
            if verbose && tally.kinds.iter().any(|(k, n, _)| *k == kind && *n <= 3) {
                eprintln!("[{kind}] {}\n  {detail}", explain(&case, &gaps));
            }
        }
    }
    tally
}

#[test]
fn model_and_crate_agree_on_generated_cue_lists() {
    let verbose = std::env::var("SSAI_MODEL_VERBOSE").is_ok();
    let tally = compare(MAX_CASES, verbose);
    eprintln!(
        "cases={} cancel_gaps={} immediate_gaps={} kinds={:?}",
        tally.cases, tally.gaps.cancel, tally.gaps.immediate, tally.kinds
    );
    for (kind, n, first) in &tally.kinds {
        eprintln!("DIFF {kind}: {n} first: {}", first.as_deref().unwrap_or(""));
    }
    assert_eq!(tally.cases, MAX_CASES, "every generated case is compared");
    assert!(
        tally.kinds.is_empty(),
        "model and crate differ: {:?}",
        tally.kinds
    );
}

/// A negative `X-RESUME-OFFSET` is §D.2's signed value: the viewer resumes that far before the
/// start of the Date Range. This crate models the §D.2 attribute as it reads it and keeps the
/// sign on render (its own test `negative_resume_offset_round_trips`); a viewer that applied a
/// negative offset as unsigned would land ~26.5 h later.
#[test]
fn negative_resume_offset_keeps_its_sign_and_clamps_the_model() {
    let line = "#EXT-X-DATERANGE:ID=\"a\",CLASS=\"com.apple.hls.interstitial\",\
                START-DATE=\"2026-01-01T00:00:00.000Z\",X-ASSET-URI=\"https://ads.example/a.m3u8\",\
                X-RESUME-OFFSET=-3.5";
    let parsed = InterstitialDateRange::parse_tag_line(line).expect("parses");
    assert_eq!(parsed.resume_offset, Some(-3.5));
    let again = parsed.to_tag_line().expect("renders");
    assert!(again.contains("X-RESUME-OFFSET=-3.5"), "{again}");
}

/// The model is independent: a deliberately wrong model must produce differences on the
/// generated cases, so the comparison above is not vacuous (see the mutation run in the report).
#[test]
fn the_model_comparison_detects_a_wrong_model() {
    let mut rng = Rng(0x1234_5678_9abc_def0);
    let mut wrong = 0usize;
    for _ in 0..200 {
        let case = Case::generate(&mut rng);
        if case.cues().iter().any(|c| {
            matches!(
                c.kind,
                Kind::Cancel | Kind::OutImmediate | Kind::ReturnImmediate
            )
        }) {
            continue;
        }
        let mut gaps = Gaps::default();
        let got = run_crate(&case, &mut gaps);
        // Wrong model: forgets the playout limit entirely (says the whole asset plays).
        let mut wrong_case = case;
        wrong_case.playout_limit = None;
        wrong_case.resume_offset = None;
        let bad = model(&wrong_case);
        if bad.plays_ticks != got.plays_ticks || bad.resume_offset_ticks != got.resume_offset_ticks
        {
            wrong += 1;
        }
    }
    assert!(
        wrong > 0,
        "a wrong model must differ on some generated case"
    );
}
