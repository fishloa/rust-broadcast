//! Demonstrate SCTE-35 → HLS `#EXT-X-DATERANGE` conversion.
//!
//! Parses a hex `splice_info_section` (Unified Streaming splice ID 2002),
//! builds a [`Timeline`] with a wall-clock [`TimeAnchor`], and emits the
//! `#EXT-X-DATERANGE:` tag line.
//!
//! Run with:
//! ```text
//! cargo run -p timed-metadata --example scte35_to_hls
//! ```

use timed_metadata::{Error, PtsUnroller, SourcePayload, TimeAnchor, TimedEvent, Timeline};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Real Unified Streaming splice: ID 2002, out-of-network, break_duration 24 s.
    let hex = "FC302100000000000000FFF01005000007D27FEF7F7E0020F580C0000000000088B9661D";
    let raw = broadcast_common::hex::hex_decode(hex).unwrap();

    // Wall-clock anchor: assume PTS 0 == 2024-01-15T12:00:00.000Z (ms since epoch).
    let utc_epoch_ms: i64 = 1_705_320_000_000; // 2024-01-15 12:00:00 UTC
    let anchor = TimeAnchor {
        pts_90k: 0,
        utc_epoch_ms,
    };

    let mut timeline = Timeline::new(anchor);

    // Parse the SCTE-35 section and unroll PTS wrap.
    let event = timeline.push_scte35(&raw).expect("valid splice");
    let _: &TimedEvent = &event;
    match &event.source {
        SourcePayload::Scte35 { raw: original } => {
            assert_eq!(original, &raw, "the source section is carried verbatim");
        }
        other => println!("source payload: {other:?}"),
    }

    // Convert to a DATERANGE.
    let daterange = timeline.to_daterange(&event).expect("anchor is set");
    let pure: Result<_, Error> = timed_metadata::convert::scte35_to_daterange(&event, &anchor);
    assert_eq!(
        pure.expect("SCTE-35-sourced event").to_tag_line()?,
        daterange.to_tag_line()?
    );
    let mut unroller = PtsUnroller::seeded(0);
    println!("unrolled PTS: {}", unroller.unroll(90_000));

    println!("Event kind  : {}", event.kind);
    println!("Event id    : {:?}", event.id);
    println!(
        "Duration    : {:?}s",
        event.duration.map(|d| d.as_seconds_f64())
    );
    println!();
    println!(
        "{}",
        daterange.to_tag_line().expect("valid DATERANGE attributes")
    );
    Ok(())
}
