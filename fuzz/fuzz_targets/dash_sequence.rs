#![no_main]

use broadcast_core::ParseWith;
use broadcast_dash::Mpd;
use dash_runtime::address::timeline::TimelineIndex;
use dash_runtime::address::{PlanOptions, plan_representation};
use dash_runtime::selection::RepRef;
use jiff::SignedDuration;
use libfuzzer_sys::fuzz_target;

const NS: &str = "urn:mpeg:dash:schema:mpd:2011";

/// Values that reach the boundaries of the arithmetic: zero, one, small,
/// the `u32`/`i64`/`u64` edges.
const EDGES: [u64; 8] = [
    0,
    1,
    2,
    1 << 31,
    u32::MAX as u64,
    i64::MAX as u64 - 1,
    u64::MAX - 1,
    u64::MAX,
];

struct Input<'a>(&'a [u8]);

impl Input<'_> {
    fn u8(&mut self) -> u8 {
        let (first, rest) = self.0.split_first().map_or((0, self.0), |(b, r)| (*b, r));
        self.0 = rest;
        first
    }

    fn u64(&mut self) -> u64 {
        let mut v = 0u64;
        for _ in 0..8 {
            v = v << 8 | u64::from(self.u8());
        }
        v
    }

    /// Mostly small numbers, sometimes an edge, sometimes any value.
    fn num(&mut self, small: u64) -> u64 {
        match self.u8() % 8 {
            0 => EDGES[usize::from(self.u8()) % EDGES.len()],
            1 => self.u64(),
            _ => u64::from(self.u8()) % small.max(1),
        }
    }

    fn signed(&mut self, small: u64) -> i64 {
        match self.u8() % 6 {
            0 => -1,
            1 => -(self.num(small) as i64).abs().max(1),
            2 => self.u64() as i64,
            _ => self.num(small) as i64,
        }
    }

    fn opt(&mut self, name: &str, small: u64) -> String {
        if self.u8() % 2 == 0 {
            String::new()
        } else {
            format!(r#" {name}="{}""#, self.num(small))
        }
    }
}

/// Patterns each referencing the previous through `P@ssp`, one `S@p` per
/// Pattern: refused nesting (5.3.9.7.1 case 3), long enough to exhaust a
/// stack if it were ever followed.
fn pattern_chain(i: &mut Input<'_>) -> String {
    let len = u32::from(i.u8()) * 118 + 3;
    let mut out = String::from(r#"<SegmentTimeline><Pattern id="1"><P d="1"/></Pattern>"#);
    for id in 2..=len {
        out.push_str(&format!(r#"<Pattern id="{id}"><P ssp="{}"/></Pattern>"#, id - 1));
    }
    for id in 1..=len {
        out.push_str(&format!(r#"<S p="{id}"/>"#));
    }
    out.push_str("</SegmentTimeline>");
    out
}

fn timeline(i: &mut Input<'_>) -> String {
    if i.u8() % 8 == 7 {
        return pattern_chain(i);
    }
    let mut out = String::from("<SegmentTimeline>");
    let patterns = i.u8() % 4;
    for id in 1..=patterns {
        out.push_str(&format!(r#"<Pattern id="{id}">"#));
        for _ in 0..(i.u8() % 4 + 1) {
            let r = i.opt("r", 8);
            if i.u8() % 4 == 0 {
                let target = i.u8() % (patterns + 1);
                out.push_str(&format!(r#"<P ssp="{target}"{r}/>"#));
            } else {
                let d = i.num(4096);
                let k = i.opt("k", 6);
                out.push_str(&format!(r#"<P d="{d}"{k}{r}/>"#));
            }
        }
        out.push_str("</Pattern>");
    }
    for _ in 0..(i.u8() % 4 + 1) {
        let t = i.opt("t", 1 << 16);
        let n = i.opt("n", 64);
        let r = i.signed(8);
        let body = match i.u8() % 3 {
            0 if patterns > 0 => format!(r#"ssp="{}""#, i.u8() % patterns + 1),
            1 if patterns > 0 => {
                let pe = i.opt("pE", 4);
                format!(r#"p="{}"{pe}"#, i.u8() % patterns + 1)
            }
            _ => {
                let d = i.num(4096);
                let k = i.opt("k", 6);
                format!(r#"d="{d}"{k}"#)
            }
        };
        out.push_str(&format!(r#"<S{t}{n} {body} r="{r}"/>"#));
    }
    out.push_str("</SegmentTimeline>");
    out
}

fn segment_info(i: &mut Input<'_>) -> String {
    let ts = i.num(100_000).max(1);
    let k = i.opt("k", 6);
    let media = match i.u8() % 3 {
        0 => "$Number$_$SubNumber$.m4s",
        1 => "$Time$_$SubNumber$.m4s",
        _ => "$Number$.m4s",
    };
    match i.u8() % 3 {
        0 => {
            let d = i.num(4096);
            let start = i.opt("startNumber", 16);
            let end = i.opt("endNumber", 16);
            let end_sub = i.opt("endSubNumber", 6);
            format!(
                r#"<SegmentTemplate timescale="{ts}" duration="{d}"{k}{start}{end}{end_sub} media="{media}" initialization="init.mp4"/>"#
            )
        }
        1 => {
            let end_sub = i.opt("endSubNumber", 6);
            format!(
                r#"<SegmentTemplate timescale="{ts}"{k}{end_sub} media="{media}" initialization="init.mp4">{}</SegmentTemplate>"#,
                timeline(i)
            )
        }
        _ => {
            let d = i.num(4096);
            let urls: String = (0..i.u8() % 8)
                .map(|n| format!(r#"<SegmentURL media="{n}.m4s"/>"#))
                .collect();
            format!(
                r#"<SegmentList timescale="{ts}" duration="{d}"{k}><Initialization sourceURL="init.mp4"/>{urls}</SegmentList>"#
            )
        }
    }
}

// Segment Sequences, Patterns, `@r`/`P@r` of any size or sign and
// `@endSubNumber` must never panic, divide by zero, allocate per segment or
// recurse without bound (5.3.9.6, 5.3.9.7, Table 25); every planned Partial
// of a Sequence has a positive duration and segments never go back in time.
fuzz_target!(|data: &[u8]| {
    let mut i = Input(data);
    let seconds = i.num(600);
    let info = segment_info(&mut i);
    let xml = format!(
        r#"<MPD xmlns="{NS}" type="static" mediaPresentationDuration="PT{seconds}S"><Period><AdaptationSet mimeType="video/mp4">{info}<Representation id="v" bandwidth="1"/></AdaptationSet></Period></MPD>"#
    );
    let Ok(mpd) = Mpd::parse_with(xml.as_bytes(), &test_harness::limits::dash()) else {
        return;
    };
    let bound = i.num(1 << 20).max(1);
    let opts = PlanOptions::new(
        dash_runtime::limits::AddressBounds::for_profile(broadcast_core::Profile::Server)
            .with_max_timeline_segments(bound),
    );
    if let Some(tl) = mpd.periods[0].adaptation_sets[0]
        .segment
        .template
        .as_ref()
        .and_then(|t| t.multi.timeline.as_ref())
        && let Ok(index) = TimelineIndex::build(tl, 1, Some(i.u64()), bound)
    {
        for _ in 0..8 {
            let _ = index.index_at_or_before(i.num(1 << 20));
            let _ = index.count_up_to_number(i.num(64));
            let _ = index.count_up_to_partial_number(i.num(64));
            let _ = index.segment(i.num(index.len().max(1)));
        }
        let _ = index.boundaries();
    }
    let Ok(planned) = plan_representation(&mpd, RepRef::at(0, 0, 0), &opts) else {
        return;
    };
    let plan = &planned.plan;
    let len = plan.len().unwrap_or(64);
    let mut previous: Option<u64> = None;
    for at in 0..len.min(64) {
        let Ok(Some(s)) = plan.get(at) else { break };
        if s.is_partial || s.partials_per_sequence > 1 {
            assert!(s.duration_ticks > 0, "{xml} at {at}");
        }
        if let Some(p) = previous {
            assert!(s.time_ticks >= p, "{xml} at {at}");
        }
        previous = Some(s.time_ticks);
    }
    for at in [len.saturating_sub(1), len / 2, i.num(len.max(1))] {
        let _ = plan.get(at);
    }
    let _ = plan.index_at_or_before(SignedDuration::from_micros(i.u64() as i64));
});
