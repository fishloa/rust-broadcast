#![no_main]

use broadcast_core::ParseWith;
use broadcast_dash::Mpd;
use dash_runtime::address::{PlanOptions, plan_representation};
use dash_runtime::selection::RepRef;
use libfuzzer_sys::fuzz_target;

const NS: &str = "urn:mpeg:dash:schema:mpd:2011";

struct Bytes<'a>(&'a [u8]);

impl Bytes<'_> {
    fn u8(&mut self) -> u8 {
        let (first, rest) = self.0.split_first().map_or((0, self.0), |(b, r)| (*b, r));
        self.0 = rest;
        first
    }

    fn small(&mut self, modulus: u64) -> u64 {
        self.u8() as u64 % modulus.max(1) + 1
    }
}

// Segment Sequences and Patterns must never panic, divide by zero or recurse
// without bound, whatever numbers the input carries (5.3.9.7, Table 25).
fuzz_target!(|data: &[u8]| {
    let mut b = Bytes(data);
    let k = b.small(8);
    let d = b.small(1 << 20);
    let ts = b.small(2_000_000);
    let ssp = b.u8() % 2 == 0;
    let cycle = b.u8() % 4 == 0;
    let pattern = if cycle {
        r#"<Pattern id="1"><P ssp="1" r="1"/></Pattern>"#
    } else {
        r#"<Pattern id="1"><P d="800" k="2"/><P d="400" k="1"/></Pattern>"#
    };
    let timeline = if ssp {
        format!(
            r#"<SegmentTimeline>{pattern}<S t="0" ssp="1" r="1"/></SegmentTimeline>"#
        )
    } else {
        format!(r#"<SegmentTimeline><S t="0" d="{d}" r="2" k="{k}"/></SegmentTimeline>"#)
    };
    let xml = format!(
        r#"<MPD xmlns="{NS}" type="static" mediaPresentationDuration="PT20S"><Period><AdaptationSet mimeType="video/mp4">
        <SegmentTemplate timescale="{ts}" media="$Time$_$SubNumber$.m4s" initialization="init.mp4">{timeline}</SegmentTemplate>
        <Representation id="v" bandwidth="1"/></AdaptationSet></Period></MPD>"#
    );
    let Ok(mpd) = Mpd::parse_with(xml.as_bytes(), &test_harness::limits::dash()) else {
        return;
    };
    let Ok(planned) = plan_representation(
        &mpd,
        RepRef::at(0, 0, 0),
        &PlanOptions::new(
            dash_runtime::limits::AddressBounds::for_profile(broadcast_core::Profile::Server)
                .with_max_timeline_segments(64),
        ),
    ) else {
        return;
    };
    for at in 0..64u64 {
        if planned.plan.get(at).ok().flatten().is_none() {
            break;
        }
    }
});
