//! `check_mpd` — validate DASH MPDs with `media_doctor::check_dash_mpd`.
//!
//! Runs the validator over the committed `fixtures/dash/segmentlist/list.mpd`
//! (a real ffmpeg on-demand presentation, expected clean) and over a dynamic
//! MPD written here with two mistakes: no `availabilityStartTime` and two
//! Representations sharing one `id`. Each finding carries a stable `rule_id`,
//! a severity and a message citing ISO/IEC 23009-1.
//!
//! ```text
//! cargo run -p media-doctor --example check_mpd
//! ```

use std::path::PathBuf;

use broadcast_common::bounded::{Limit, read_file_bounded_string};
use media_doctor::{Report, check_dash_mpd};

/// The largest MPD this example reads; the fixture is a few kilobytes.
const MPD_BYTES: u64 = 1 << 20;
const MPD_LIMIT: Limit = Limit::new("MPD", MPD_BYTES);

const FINDING_CAP: usize = 100;
const BROKEN: &str = r#"<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="dynamic"
    minimumUpdatePeriod="PT2S">
  <Period id="1" start="PT0S">
    <AdaptationSet mimeType="video/mp4">
      <SegmentTemplate timescale="1000" duration="2000" media="$Number$.m4s"/>
      <Representation id="v" bandwidth="500000"/>
      <Representation id="v" bandwidth="900000"/>
    </AdaptationSet>
  </Period>
</MPD>"#;

fn check(name: &str, text: &str) -> Report {
    let limits = broadcast_dash::limits::Limits::for_profile(broadcast_core::Profile::Headend)
        .with_max_bytes(4 << 20)
        .with_max_depth(32)
        .with_max_elements(100_000)
        .with_max_attribute_bytes(8 * 1024)
        .with_max_attributes(256)
        .with_max_periods(1_000)
        .with_max_adaptation_sets(1_000)
        .with_max_representations(1_000)
        .with_max_timeline_entries(100_000)
        .with_max_base_urls(64)
        .with_max_segment_urls(100_000);
    let mut report = Report::with_cap(FINDING_CAP);
    check_dash_mpd(text, &mut report, &limits);
    println!("{name}: {} finding(s)", report.findings().len());
    for finding in report.findings() {
        println!(
            "  [{}] {}: {}",
            finding.severity.name(),
            finding.rule_id,
            finding.message
        );
    }
    report
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| test_fixtures::path("dash/segmentlist/list.mpd"));
    let xml = read_file_bounded_string(&path, MPD_LIMIT)?;
    let clean = check("list.mpd", &xml);
    let broken = check("broken dynamic MPD", BROKEN);
    if !clean.findings().is_empty() || broken.findings().len() < 2 {
        return Err("expected a clean fixture and two findings in the broken MPD".into());
    }
    Ok(())
}
