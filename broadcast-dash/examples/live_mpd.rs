//! Read the timing of a live (`type="dynamic"`) MPD: the availability start,
//! publish time, update period, time-shift buffer and each Representation's
//! Segment duration, and the `xs:duration`/`xs:dateTime` forms they are
//! written in (ISO/IEC 23009-1:2026 5.3.1.2, Table 3).
//!
//! The MPD is the committed `fixtures/dash/live-number/live.mpd`, captured from
//! a live ffmpeg DASH output.
//!
//! Run with `cargo run -p broadcast-dash --example live_mpd`.

use broadcast_common::bounded::{Limit, read_file_bounded_string};
use broadcast_core::ParseWith;
use broadcast_dash::duration::xs_duration;
use broadcast_dash::inherit::{SegmentInfo, resolve_segment_info};
use broadcast_dash::limits::Limits;
use broadcast_dash::xs_datetime::format_xs_datetime;
use broadcast_dash::{Mpd, PresentationType};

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
    let path = test_fixtures::path("dash/live-number/live.mpd");
    let xml = read_file_bounded_string(&path, MPD_LIMIT)?;
    let mpd = Mpd::parse_with(xml.as_bytes(), &LIMITS)?;
    assert_eq!(mpd.kind, PresentationType::Dynamic);

    if let Some(start) = mpd.availability_start_time {
        println!("availabilityStartTime {}", format_xs_datetime(start)?);
    }
    if let Some(published) = mpd.publish_time {
        println!("publishTime           {}", format_xs_datetime(published)?);
    }
    for (name, value) in [
        ("minimumUpdatePeriod", mpd.minimum_update_period),
        ("timeShiftBufferDepth", mpd.time_shift_buffer_depth),
        (
            "suggestedPresentationDelay",
            mpd.suggested_presentation_delay,
        ),
    ] {
        if let Some(duration) = value {
            println!("{name:<27} {} ({duration:?})", xs_duration(duration));
        }
    }
    for timing in &mpd.utc_timings {
        println!("UTCTiming {} -> {}", timing.scheme, timing.value);
    }

    for period in &mpd.periods {
        for set in &period.adaptation_sets {
            for rep in &set.representations {
                if let SegmentInfo::Template(template) = resolve_segment_info(period, set, rep)? {
                    let multi = &template.multi;
                    let duration = multi.duration.ok_or("no @duration")?;
                    println!(
                        "representation {} ({:?}): a Segment every {duration}/{} s from number {}",
                        rep.id,
                        set.content_type,
                        multi.timescale.get(),
                        multi.start_number
                    );
                }
            }
        }
    }
    Ok(())
}
