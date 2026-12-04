//! The automation side of a SCTE 104 session: open it, keep it alive, and
//! send a cue scheduled for a UTC time that asks the injector for a splice
//! with a segmentation descriptor and a tier, plus a ready-made SCTE 35
//! command image carried with `inject_section_data`.
//!
//! Run with: `cargo run -p scte104 --example scheduled_cue`

use broadcast_core::{Parse, Serialize};
use scte104::operations::inject_section_data::InjectSectionData;
use scte104::operations::insert_segmentation_descriptor::InsertSegmentationDescriptor;
use scte104::operations::insert_tier::InsertTier;
use scte104::operations::splice_request::{SpliceInsertType, SpliceRequest};
use scte104::operations::{AliveRequest, AnyOperation, AnySingleOperation, InitRequest, Operation};
use scte104::time::{Time, Timestamp, UtcTimestamp};
use scte104::traits::OperationDef;
use scte104::{MultipleOperationMessage, SingleOperationMessage};

const AS_INDEX: u8 = 1;
const DPI_PID_INDEX: u16 = 0;
const SCTE35_TIME_SIGNAL: u8 = 0x06;
const AD_ID_UPID: u8 = 0x03;
const PROVIDER_PLACEMENT_OPPORTUNITY_START: u8 = 0x34;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let init = SingleOperationMessage::new_request(
        InitRequest::OP_ID,
        0,
        AS_INDEX,
        1,
        DPI_PID_INDEX,
        AnySingleOperation::InitRequest(InitRequest),
    );
    let alive = SingleOperationMessage::new_request(
        AliveRequest::OP_ID,
        0,
        AS_INDEX,
        2,
        DPI_PID_INDEX,
        AnySingleOperation::AliveRequest(AliveRequest {
            time: Time {
                seconds: 1_400_000_000,
                microseconds: 250_000,
            },
        }),
    );
    for msg in [&init, &alive] {
        let bytes = msg.try_to_bytes()?;
        assert_eq!(&SingleOperationMessage::parse(&bytes)?, msg);
        println!("single op {:#06x}: {} bytes", msg.op_id, bytes.len());
    }

    let time_signal_body = [0xFE, 0x00, 0x0D, 0xBB, 0xA0];
    let operations = vec![
        Operation {
            op_id: SpliceRequest::OP_ID,
            data: AnyOperation::SpliceRequest(SpliceRequest {
                splice_insert_type: SpliceInsertType::SpliceStartNormal,
                splice_event_id: 7,
                unique_program_id: 1,
                pre_roll_time: 4000,
                break_duration: 300,
                avail_num: 1,
                avails_expected: 1,
                auto_return_flag: 1,
                not_an_entry_flag: 0,
            }),
        },
        Operation {
            op_id: InsertSegmentationDescriptor::OP_ID,
            data: AnyOperation::InsertSegmentationDescriptor(InsertSegmentationDescriptor {
                segmentation_event_id: 0x1000_0001,
                duration: 30,
                segmentation_upid_type: AD_ID_UPID,
                segmentation_upid: b"ABCD01234567",
                segmentation_type_id: PROVIDER_PLACEMENT_OPPORTUNITY_START,
                segment_num: 1,
                segments_expected: 1,
                delivery_not_restricted_flag: 1,
                ..Default::default()
            }),
        },
        Operation {
            op_id: InsertTier::OP_ID,
            data: AnyOperation::InsertTier(InsertTier { tier_data: 0x0FFF }),
        },
        Operation {
            op_id: InjectSectionData::OP_ID,
            data: AnyOperation::InjectSectionData(InjectSectionData {
                scte35_protocol_version: 0,
                scte35_command_type: SCTE35_TIME_SIGNAL,
                scte35_command_contents: &time_signal_body,
            }),
        },
    ];
    let cue = MultipleOperationMessage::new(
        0,
        AS_INDEX,
        3,
        DPI_PID_INDEX,
        0,
        Timestamp::Utc(UtcTimestamp {
            seconds: 1_400_000_010,
            microseconds: 0,
        }),
        operations,
    );
    let bytes = cue.try_to_bytes()?;
    let parsed = MultipleOperationMessage::parse(&bytes)?;
    assert_eq!(parsed, cue);
    println!(
        "multiple op message: {} bytes, timestamp type {}",
        bytes.len(),
        parsed.timestamp.time_type()
    );
    for op in &parsed.operations {
        match &op.data {
            AnyOperation::InsertSegmentationDescriptor(seg) => println!(
                "  {}: event {:#010X}, UPID {:?}",
                op.data.name(),
                seg.segmentation_event_id,
                String::from_utf8_lossy(seg.segmentation_upid)
            ),
            other => println!("  {}", other.name()),
        }
    }
    Ok(())
}
