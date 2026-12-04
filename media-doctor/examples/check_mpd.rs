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

use media_doctor::{Report, check_dash_mpd};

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
    let limits = broadcast_dash::limits::Limits {
        max_bytes: 4 << 20,
        max_depth: 32,
        max_elements: 100_000,
        max_attribute_bytes: 8 * 1024,
        max_attributes: 256,
        max_periods: 1_000,
        max_adaptation_sets: 1_000,
        max_representations: 1_000,
        max_timeline_entries: 100_000,
        max_base_urls: 64,
        max_segment_urls: 100_000,
    };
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
    let clean = check(
        "list.mpd",
        &test_fixtures::read_to_string("dash/segmentlist/list.mpd"),
    );
    let broken = check("broken dynamic MPD", BROKEN);
    if !clean.findings().is_empty() || broken.findings().len() < 2 {
        return Err("expected a clean fixture and two findings in the broken MPD".into());
    }
    Ok(())
}
