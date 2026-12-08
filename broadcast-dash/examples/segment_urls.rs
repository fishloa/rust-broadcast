//! Resolve each Representation's effective `SegmentTemplate` through the
//! Period > AdaptationSet > Representation inheritance chain and list its
//! initialization and media Segment URLs (ISO/IEC 23009-1:2026 5.3.9.1,
//! 5.3.9.4.4, 5.3.9.6).
//!
//! The MPD is the committed `fixtures/dash/manifest-inheritance.mpd`, which
//! splits its template attributes across all three levels.
//!
//! Run with `cargo run -p broadcast-dash --example segment_urls`.

use broadcast_common::bounded::{Limit, read_file_bounded_string};
use broadcast_core::ParseWith;
use broadcast_dash::Mpd;
use broadcast_dash::inherit::{SegmentInfo, TemplateInfo, resolve_segment_info};
use broadcast_dash::limits::Limits;
use broadcast_dash::template::substitute;

const MPD_BYTES: u64 = 1 << 20;

const MPD_LIMIT: Limit = Limit::new("MPD", MPD_BYTES);

const LIMITS: Limits = Limits::for_profile(broadcast_core::Profile::Headend)
    .with_max_bytes(MPD_BYTES as usize)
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

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = test_fixtures::path("dash/manifest-inheritance.mpd");
    let xml = read_file_bounded_string(&path, MPD_LIMIT)?;
    let mpd = Mpd::parse_with(xml.as_bytes(), &LIMITS)?;

    for period in &mpd.periods {
        for set in &period.adaptation_sets {
            for rep in &set.representations {
                match resolve_segment_info(period, set, rep)? {
                    SegmentInfo::Template(template) => list(&rep.id, rep.bandwidth, &template)?,
                    other => println!("representation {}: not a template ({other:?})", rep.id),
                }
            }
        }
    }
    Ok(())
}

/// Print the initialization URL and one media URL per timeline Segment.
fn list(
    id: &str,
    bandwidth: u64,
    template: &TemplateInfo,
) -> Result<(), Box<dyn std::error::Error>> {
    let multi = &template.multi;
    println!(
        "representation {id}: timescale {}, startNumber {}",
        multi.timescale.get(),
        multi.start_number
    );
    if let Some(init) = &template.initialization {
        println!(
            "  init  {}",
            substitute(init, id, None, None, bandwidth).map_err(|e| e.to_string())?
        );
    }
    let media = template.media.as_deref().ok_or("no @media")?;
    let timeline = multi.timeline.as_ref().ok_or("no SegmentTimeline")?;
    let mut number = multi.start_number;
    let mut time = 0u64;
    for entry in &timeline.entries {
        time = entry.t.unwrap_or(time);
        let duration = entry.d.ok_or("an S element without @d")?;
        let repeats = u64::try_from(entry.r).map_err(|_| "an open-ended @r needs the live edge")?;
        for _ in 0..=repeats {
            let url = substitute(media, id, Some(number), Some(time), bandwidth)
                .map_err(|e| e.to_string())?;
            println!("  media {url} (t={time}, d={duration})");
            number += 1;
            time += duration;
        }
    }
    Ok(())
}
