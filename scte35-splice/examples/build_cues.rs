//! Build the two cues an ad-insertion chain sends, carry them as base64 and
//! hex text, and read them back.
//!
//! - A `time_signal()` with a `segmentation_descriptor()`: a 30 s provider
//!   placement opportunity identified by an Ad-ID UPID.
//! - A `splice_insert()` taking the programme out of network for 30 s, with a
//!   `pts_adjustment` the splicer adds to the splice time.
//!
//! Run with: `cargo run -p scte35-splice --example build_cues`

use std::time::Duration;

use broadcast_common::base64::{base64_decode_strict, base64_encode};
use broadcast_common::clock33::{Clock33, WRAP_33BIT};
use broadcast_common::hex::{hex_decode, hex_encode};
use broadcast_core::{Parse, Serialize};
use scte35_splice::commands::{AnyCommand, ProgramSplice, SpliceInsert, SpliceMode, TimeSignal};
use scte35_splice::descriptor_loop::SpliceDescriptorLoop;
use scte35_splice::descriptors::{
    AnySpliceDescriptor, SegmentationDescriptor, SegmentationTypeId, SegmentationUpidType,
};
use scte35_splice::time::{BreakDuration, SpliceTime, duration_to_ticks, ticks_to_duration};
use scte35_splice::{SpliceInfoSection, splice_event};

const MAX_33_BIT: u64 = WRAP_33BIT - 1;
const MAX_40_BIT: u64 = (1 << 40) - 1;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let thirty_seconds = Duration::from_secs(30);
    let splice_at = Clock33::try_new(900_000)?;

    let segmentation = SegmentationDescriptor {
        segmentation_event_id: 0x1000_0001,
        segmentation_duration: duration_to_ticks(thirty_seconds, MAX_40_BIT),
        segmentation_upid_type: SegmentationUpidType::AdId,
        segmentation_upid: b"ABCD01234567",
        segmentation_type_id: SegmentationTypeId::ProviderPlacementOpportunityStart,
        segment_num: 1,
        segments_expected: 1,
        ..Default::default()
    };
    let loop_bytes = segmentation.try_to_bytes()?;
    let time_signal = SpliceInfoSection::new_clear(
        AnyCommand::TimeSignal(TimeSignal {
            splice_time: SpliceTime::at(splice_at),
        }),
        SpliceDescriptorLoop::new(&loop_bytes),
    );
    let time_signal_bytes = time_signal.try_to_bytes()?;

    let text = base64_encode(&time_signal_bytes);
    println!("time_signal base64 : {text}");
    let decoded = base64_decode_strict(&text)?;
    let parsed = SpliceInfoSection::parse(&decoded)?;
    assert_eq!(parsed, time_signal);
    for descriptor in parsed.descriptors() {
        if let AnySpliceDescriptor::Segmentation(seg) = descriptor? {
            println!(
                "segmentation       : {} event {:#010X}, UPID {} {:?}, duration {:?}",
                seg.segmentation_type_id,
                seg.segmentation_event_id,
                seg.segmentation_upid_type,
                String::from_utf8_lossy(seg.segmentation_upid),
                seg.segmentation_duration.map(ticks_to_duration),
            );
        }
    }

    let insert = SpliceInsert {
        splice_event_id: 0x4800_0090,
        out_of_network_indicator: true,
        mode: SpliceMode::Program(ProgramSplice::At(SpliceTime::at(splice_at))),
        break_duration: Some(BreakDuration::new(
            true,
            duration_to_ticks(thirty_seconds, MAX_33_BIT).ok_or("duration out of range")?,
        )),
        unique_program_id: 1,
        ..Default::default()
    };
    let mut splice_insert = SpliceInfoSection::new_clear(
        AnyCommand::SpliceInsert(insert),
        SpliceDescriptorLoop::new(&[]),
    );
    splice_insert.pts_adjustment = 45_000;
    let hex = hex_encode(&splice_insert.try_to_bytes()?);
    println!("splice_insert hex  : {hex}");

    let bytes = hex_decode(&hex).ok_or("not hex")?;
    let parsed = SpliceInfoSection::parse(&bytes)?;
    let clear = parsed.clear.as_ref().ok_or("encrypted section")?;
    let event = splice_event(&clear.command, parsed.pts_adjustment).ok_or("not a splice_insert")?;
    println!(
        "splice_insert      : {} at PTS {:?} ({:?} on the 90 kHz clock)",
        event.kind(),
        event.times,
        event
            .times
            .iter()
            .map(|&t| ticks_to_duration(t))
            .collect::<Vec<_>>(),
    );
    assert_eq!(event.times, vec![945_000]);
    Ok(())
}
