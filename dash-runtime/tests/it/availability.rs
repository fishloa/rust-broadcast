//! Availability and live-edge arithmetic: the closed forms against brute force
//! over the per-segment formulas, monotonicity, window bounds and extreme
//! inputs (no panic, no wrap).

use crate::common;

use broadcast_core::ParseWith;
use broadcast_dash::Mpd;
use common::Rng;
use dash_runtime::address::{PlanOptions, plan_representation};
use dash_runtime::selection::RepRef;
use dash_runtime::timing::availability::ato_seconds;
use dash_runtime::timing::live_edge::{join_index, newest_complete, oldest_in_window, window};
use jiff::SignedDuration;

const NS: &str = "urn:mpeg:dash:schema:mpd:2011";

fn timestamp_from_micros(us: i64) -> jiff::Timestamp {
    jiff::Timestamp::from_microsecond(us).unwrap()
}

fn dynamic_mpd(
    ast_s: i64,
    ps_s: u64,
    ts: u64,
    d: u64,
    tsb_s: Option<u64>,
    ato: Option<f64>,
) -> Mpd {
    let ast = jiff::Timestamp::from_second(ast_s).unwrap();
    let tsb = tsb_s.map_or(String::new(), |t| {
        format!(r#" timeShiftBufferDepth="PT{t}S""#)
    });
    let ato = ato.map_or(String::new(), |a| {
        format!(r#" availabilityTimeOffset="{a}""#)
    });
    let xml = format!(
        r#"<MPD xmlns="{NS}" type="dynamic" availabilityStartTime="{ast}"{tsb}>
           <Period id="p" start="PT{ps_s}S"><AdaptationSet mimeType="video/mp4">
           <Representation id="v" bandwidth="1"><SegmentTemplate timescale="{ts}" duration="{d}"{ato} media="$Number$.m4s"/></Representation>
           </AdaptationSet></Period></MPD>"#
    );
    Mpd::parse_with(xml.as_bytes(), &test_harness::limits::dash())
        .unwrap_or_else(|e| panic!("{e}\n{xml}"))
}

#[test]
fn closed_form_equals_brute_force_over_segment_formulas() {
    let mut rng = Rng(0xA11CE);
    let scales = [1u64, 25, 1000, 12_800, 44_100, 48_000, 90_000, 1_000_000];
    let mut checked = 0;
    for _ in 0..2_000 {
        let ts = scales[rng.below(scales.len() as u64) as usize];
        let d = rng.range(1, ts * 6 + 7);
        let ast_s = i64::try_from(rng.range(0, 4_000_000_000)).unwrap();
        let ps_s = rng.below(10_000);
        let tsb_s = (rng.below(3) != 0).then(|| rng.range(1, 600));
        let ato =
            (rng.below(3) == 0).then(|| (rng.below(300) as f64 / 100.0) * (d as f64 / ts as f64));
        let m = dynamic_mpd(ast_s, ps_s, ts, d, tsb_s, ato);
        let p = plan_representation(
            &m,
            RepRef::at(0, 0, 0),
            &PlanOptions::new(ADDRESS_BOUNDS).with_availability_time_offset(true),
        )
        .unwrap();
        let seg_us = (i128::from(d) * 1_000_000 / i128::from(ts)).max(1);
        let origin = (i128::from(ast_s) + i128::from(ps_s)) * 1_000_000;
        let horizon = seg_us * 300;
        let now_us = origin + i128::from(rng.below(u64::try_from(horizon).unwrap())) - seg_us / 2;
        let now = timestamp_from_micros(now_us.clamp(i64::MIN as i128, i64::MAX as i128) as i64);
        let brute_newest = (0..1_000u64)
            .take_while(|i| {
                p.plan
                    .get(*i)
                    .unwrap()
                    .unwrap()
                    .available_from
                    .is_some_and(|a| a <= now)
            })
            .last();
        assert_eq!(
            newest_complete(&p.plan, now),
            brute_newest,
            "ts={ts} d={d} ato={ato:?}"
        );
        if let Some(newest) = brute_newest {
            let brute_oldest = (0..=newest).find(|i| {
                p.plan
                    .get(*i)
                    .unwrap()
                    .unwrap()
                    .available_until
                    .is_none_or(|u| u >= now)
            });
            assert_eq!(oldest_in_window(&p.plan, now), brute_oldest);
            if let Some(w) = window(&p.plan, now) {
                assert!(w.oldest <= w.newest);
                let delay = std::time::Duration::from_secs(rng.below(120));
                let j = join_index(&p.plan, now, delay).unwrap();
                assert!(j >= w.oldest && j <= w.newest);
            }
        }
        checked += 1;
    }
    assert_eq!(checked, 2_000);
}

#[test]
fn newest_complete_is_monotone_in_the_clock() {
    let mut rng = Rng(5);
    let m = dynamic_mpd(1_700_000_000, 0, 90_000, 180_000, Some(60), None);
    let p =
        plan_representation(&m, RepRef::at(0, 0, 0), &PlanOptions::new(ADDRESS_BOUNDS)).unwrap();
    let base = 1_700_000_000i64 * 1_000_000;
    let mut last: Option<u64> = None;
    let mut now = base;
    for _ in 0..5_000 {
        now += i64::try_from(rng.below(3_000_000)).unwrap();
        let ts = timestamp_from_micros(now);
        let n = newest_complete(&p.plan, ts);
        assert!(n >= last, "{n:?} < {last:?}");
        last = n;
        if let Some(w) = window(&p.plan, ts) {
            assert!(w.oldest <= w.newest);
        }
    }
}

#[test]
fn extreme_inputs_never_panic_or_wrap() {
    for (ast_s, d, ts) in [
        (0i64, 1u64, 1u64),
        (i64::from(i32::MAX), u64::MAX, 1),
        (253_402_207_200, 1, 1_000_000),
        (-62_135_596_800, u64::from(u32::MAX), 1),
    ] {
        let m = dynamic_mpd(ast_s, 0, ts, d.max(1), Some(1), Some(1.0e300));
        let p = plan_representation(
            &m,
            RepRef::at(0, 0, 0),
            &PlanOptions::new(ADDRESS_BOUNDS).with_availability_time_offset(true),
        )
        .unwrap();
        for now in [
            jiff::Timestamp::MIN,
            jiff::Timestamp::from_microsecond(-1).unwrap(),
            jiff::Timestamp::from_microsecond(0).unwrap(),
            jiff::Timestamp::MAX,
        ] {
            let _ = newest_complete(&p.plan, now);
            let _ = oldest_in_window(&p.plan, now);
            let _ = join_index(&p.plan, now, std::time::Duration::MAX);
        }
        let _ = p.plan.get(u64::MAX);
        let _ = p.plan.get(0);
    }
    assert_eq!(ato_seconds(f64::INFINITY), ato_seconds(1.0e30));
    assert_eq!(ato_seconds(f64::NAN), SignedDuration::ZERO);
    assert_eq!(ato_seconds(1.5), SignedDuration::from_micros(1_500_000));
    assert_eq!(ato_seconds(-0.25), SignedDuration::from_micros(-250_000));
}

#[test]
fn availability_time_offset_makes_segments_available_earlier_only_when_applied() {
    let m = dynamic_mpd(1_700_000_000, 0, 1, 2, Some(30), Some(1.5));
    let with = plan_representation(
        &m,
        RepRef::at(0, 0, 0),
        &PlanOptions::new(ADDRESS_BOUNDS).with_availability_time_offset(true),
    )
    .unwrap();
    let without =
        plan_representation(&m, RepRef::at(0, 0, 0), &PlanOptions::new(ADDRESS_BOUNDS)).unwrap();
    let a = with.plan.get(0).unwrap().unwrap().available_from.unwrap();
    let b = without
        .plan
        .get(0)
        .unwrap()
        .unwrap()
        .available_from
        .unwrap();
    assert_eq!(b.duration_since(a), SignedDuration::from_micros(1_500_000));
    assert_eq!(
        with.plan.get(0).unwrap().unwrap().available_until,
        without.plan.get(0).unwrap().unwrap().available_until,
        "the end of the window is not shifted"
    );
}

#[test]
fn formulas_on_hand_computed_numbers() {
    // SegAvailStart = AST + PeriodStart + MPDstart + MPDduration - ATO.
    // AST 0, PeriodStart 100 s, a 5 s segment (timescale 1, duration 5 ticks)
    // at MPDstart 10 s, ATO 3 s: available from 112 s after the epoch.
    let m = dynamic_mpd(0, 100, 1, 5, Some(7), Some(3.0));
    let p = plan_representation(
        &m,
        RepRef::at(0, 0, 0),
        &PlanOptions::new(ADDRESS_BOUNDS).with_availability_time_offset(true),
    )
    .unwrap();
    let seg = p.plan.get(2).unwrap().unwrap();
    assert_eq!(seg.start, SignedDuration::from_secs(10));
    assert_eq!(seg.duration, std::time::Duration::from_secs(5));
    // available_from = 0 + 100 s + 10 s + 5 s - 3 s = 112 s.
    assert_eq!(
        seg.available_from.unwrap(),
        jiff::Timestamp::from_second(112).unwrap()
    );
    // available_until = 0 + 100 s + 10 s + 2 x 5 s + 7 s = 127 s.
    assert_eq!(
        seg.available_until.unwrap(),
        jiff::Timestamp::from_second(127).unwrap()
    );
    // No time-shift buffer: the segment never leaves the window.
    let m = dynamic_mpd(0, 100, 1, 5, None, None);
    let p =
        plan_representation(&m, RepRef::at(0, 0, 0), &PlanOptions::new(ADDRESS_BOUNDS)).unwrap();
    assert_eq!(p.plan.get(2).unwrap().unwrap().available_until, None);
}

// Minimized from the `dash_address` fuzz target: a SegmentTimeline whose
// second `S@t` puts the segment's availability start far past the `Timestamp`
// range. The plan used to drop that instant to `None`, which reads as "no
// availability information" -- so `newest_complete` stopped the live edge at
// the previous segment while the client treated the same segment as
// available now.
const AVAILABILITY_PAST_TIMESTAMP_RANGE: &str = r#"<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="dynamic" availabilityStartTime="2017-08-20T21:34:42Z" mediaPresentationDuration="PT8232096S">
  <Period start="PT538853S"><AdaptationSet><Representation id="r" bandwidth="1">
    <SegmentTemplate timescale="46095" startNumber="0" presentationTimeOffset="0" endNumber="499632401767" media="$Time$.m4s"><SegmentTimeline><S d="1013275421676" r="0"/><S t="16999940616948018155" d="1009861803077" r="360"/></SegmentTimeline></SegmentTemplate>
  </Representation></AdaptationSet></Period></MPD>"#;

#[test]
fn availability_past_the_timestamp_range_saturates_instead_of_vanishing() {
    let m = Mpd::parse_with(
        AVAILABILITY_PAST_TIMESTAMP_RANGE.as_bytes(),
        &test_harness::limits::dash(),
    )
    .unwrap();
    let p =
        plan_representation(&m, RepRef::at(0, 0, 0), &PlanOptions::new(ADDRESS_BOUNDS)).unwrap();
    let first = p.plan.get(0).unwrap().unwrap();
    let second = p.plan.get(1).unwrap().unwrap();
    assert_eq!(
        first.available_from,
        Some(timestamp_from_micros(1_525_786_063_271_526)),
        "the in-range segment keeps its exact availability start"
    );
    assert_eq!(
        second.available_from,
        Some(jiff::Timestamp::MAX),
        "an instant past the Timestamp range saturates, it does not become None"
    );
    // At a now well before that instant the live edge is the first segment and
    // the next one is not claimed complete.
    let now = jiff::Timestamp::from_second(3_903_964_276).unwrap();
    let newest = newest_complete(&p.plan, now).unwrap();
    assert_eq!(newest, 0);
    assert!(
        p.plan
            .get(newest + 1)
            .unwrap()
            .unwrap()
            .available_from
            .unwrap()
            > now
    );
}

const ADDRESS_BOUNDS: dash_runtime::limits::AddressBounds =
    dash_runtime::limits::AddressBounds::for_profile(broadcast_core::Profile::Headend)
        .with_max_timeline_segments(1_000_000)
        .with_max_base_candidates(64);
