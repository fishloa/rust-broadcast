//! Demonstrate SCTE-35 → DASH `emsg` conversion.
//!
//! Parses a hex `splice_info_section` (Unified Streaming splice ID 2002),
//! builds a [`Timeline`], and serializes the event as a DASH `emsg` box,
//! printing the hex bytes.
//!
//! Run with:
//! ```text
//! cargo run -p timed-metadata --example scte35_to_dash
//! ```

use broadcast_core::timescale::Timescale;
use isobmff::emsg::PresentationTime;
use timed_metadata::{TimeAnchor, Timeline, convert::EmsgConfig};

fn timescale(value: u32) -> Timescale {
    Timescale::try_new(value).expect("a non-zero timescale")
}

fn main() {
    // Real Unified Streaming splice: ID 2002, out-of-network, break_duration 24 s.
    let hex = "FC302100000000000000FFF01005000007D27FEF7F7E0020F580C0000000000088B9661D";
    let raw = broadcast_common::hex::hex_decode(hex).unwrap();

    let anchor = TimeAnchor {
        pts_90k: 0,
        utc_epoch_ms: 1_705_320_000_000,
    };
    let mut timeline = Timeline::new(anchor);
    let event = timeline.push_scte35(&raw).expect("valid splice");

    // Build emsg config: 90 kHz timescale, segment-relative delta 0, 24 s duration.
    let cfg = EmsgConfig::new(
        timescale(90_000),
        PresentationTime::Absolute(90_000),
        Some(2_160_000),  // 24s * 90000
        "34".to_string(), // segmentation_type_id for Provider Ad Start
        event.id.unwrap_or(0),
    );

    let emsg_bytes = timeline
        .to_emsg(&event, &cfg)
        .expect("SCTE-35-sourced event");

    println!("Event kind  : {}", event.kind);
    println!("Event id    : {:?}", event.id);
    println!("emsg length : {} bytes", emsg_bytes.len());
    println!();
    println!(
        "emsg hex: {}",
        emsg_bytes
            .iter()
            .map(|b| format!("{b:02X}"))
            .collect::<Vec<_>>()
            .join("")
    );

    use timed_metadata::convert::{SegmentTiming, emsg_to_v0, emsg_to_v1, scte35_to_emsg};
    let direct = scte35_to_emsg(&raw, &cfg).expect("direct conversion");
    assert_eq!(direct, emsg_bytes);
    let timing = SegmentTiming {
        earliest_presentation_time: 90_000,
        presentation_time_offset: 0,
        timescale: timescale(90_000),
    };
    let emsg = isobmff::emsg::EmsgBox::parse(&emsg_bytes).expect("emsg parses");
    let v1 = emsg_to_v1(&emsg, &timing).expect("v1 conversion");
    let v0 = emsg_to_v0(&v1, &timing);
    println!(
        "re-timed emsg: v1={} bytes, v0={:?}",
        v1.serialized_len(),
        v0.as_ref()
            .map(|e| e.serialized_len())
            .map_err(|e| e.to_string())
    );

    // Verify round-trip: extract the splice from the emsg and compare.
    use timed_metadata::convert::emsg_to_scte35;
    let extracted = emsg_to_scte35(&emsg_bytes).expect("round-trip");
    assert_eq!(extracted, raw, "splice bytes must survive verbatim");
    println!();
    println!("Round-trip verified: splice bytes survive verbatim in emsg message_data.");
}
