//! Judge SCTE-35 cues against the programme's clock and run `media-doctor`'s
//! structural checks over a window of the stream.
//!
//! [`check_section`] parses one `splice_info_section` (ANSI/SCTE 35 §9.6.1)
//! and says whether its `splice_insert` lands in the future, in the past or
//! immediately, relative to a PTS the caller last saw on the programme's
//! reference PID. [`run_structural_checks`] runs the sync byte, PAT/PMT
//! version, continuity counter, PCR, PTS, codec signalling and SCTE-35 checks
//! over one buffer of whole TS packets. Both record their counters through the
//! `metrics` facade as well as returning the result, so a host with a
//! Prometheus recorder installed gets them for free.
//!
//! Run with: `cargo run -p compliance-probe --example cues_and_structure`

use std::num::NonZeroUsize;

use compliance_probe::scte35::{Scte35Sanity, check_section};
use compliance_probe::{metric_names, run_structural_checks};
use scte35_splice::TrackerLimits;

const MAX_FINDINGS: usize = 64;
const PTS_TICKS_PER_SECOND: u64 = 90_000;
const BEFORE_CUE_PTS: u64 = PTS_TICKS_PER_SECOND * 60;
const AFTER_CUE_PTS: u64 = PTS_TICKS_PER_SECOND * 120;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cue = test_fixtures::read("scte35/splice-insert-pts-adjustment.bin");
    let early = check_section(&cue, BEFORE_CUE_PTS);
    let late = check_section(&cue, AFTER_CUE_PTS);
    let broken = check_section(&cue[..cue.len() / 2], BEFORE_CUE_PTS);
    println!("a cue for 100 s, seen at 60 s: {early}; seen at 120 s: {late}; truncated: {broken}");
    if early != Scte35Sanity::InFuture
        || late != Scte35Sanity::InPast
        || broken != Scte35Sanity::Malformed
    {
        return Err("expected future, past and malformed".into());
    }

    let capture = test_fixtures::read("ts/m6-single.ts");
    let limits = TrackerLimits::for_profile(broadcast_core::Profile::Headend)
        .with_max_open_events(NonZeroUsize::new(64).ok_or("non-zero")?);
    let report = run_structural_checks(&capture, MAX_FINDINGS, limits);
    println!(
        "{} structural finding(s) over {} packets, counted as {}",
        report.findings().len(),
        capture.len() / 188,
        metric_names::STRUCTURAL_FINDINGS_TOTAL
    );
    for finding in report.findings().iter().take(5) {
        println!("  {}: {}", finding.rule_id, finding.message);
    }
    Ok(())
}
