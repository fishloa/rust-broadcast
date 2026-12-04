//! ANSI/SCTE 104 2023 (Automation System to Compression System
//! Communications API): the `single_operation_message` and
//! `multiple_operation_message` an automation (playout) system and an
//! injector exchange, with every operation of the opID allocation tables
//! typed.
//!
//! SCTE 104 is how automation asks a compression or injection system to put
//! SCTE 35 cueing into the transport stream it emits. This crate gives the
//! wire messages: message framing (§8.2.2, §8.2.3), the basic, normal,
//! supplemental and control operations (Tables 8-3 and 8-4), and the
//! `time()` and timestamp structures (§12.4, §12.5). An opID it does not
//! know round-trips as `Unknown`. It holds no transport, session state or
//! timers, and does not build the SCTE 35 section itself; that is
//! `scte35-splice`, and `inject_section_data` carries a SCTE 35 command image
//! as bytes.
//!
//! It depends only on `broadcast-core`. Every message parses and serialises
//! byte for byte, `messageSize` is derived rather than stored, and an
//! operation body with trailing bytes is refused. `no_std` + `alloc`.
//!
//! # Quickstart
//!
//! Build a `multiple_operation_message` asking for a splice, serialise it and
//! parse it back:
//!
//! ```rust
//! use broadcast_core::{Parse, Serialize};
//! use scte104::MultipleOperationMessage;
//! use scte104::operations::splice_request::{SpliceInsertType, SpliceRequest};
//! use scte104::operations::{AnyOperation, Operation};
//! use scte104::time::Timestamp;
//! use scte104::traits::OperationDef;
//!
//! let splice = Operation {
//!     op_id: SpliceRequest::OP_ID,
//!     data: AnyOperation::SpliceRequest(SpliceRequest {
//!         splice_insert_type: SpliceInsertType::SpliceStartNormal,
//!         splice_event_id: 42,
//!         unique_program_id: 1,
//!         pre_roll_time: 5000,
//!         break_duration: 300,
//!         avail_num: 0,
//!         avails_expected: 0,
//!         auto_return_flag: 1,
//!         not_an_entry_flag: 0,
//!     }),
//! };
//! let msg = MultipleOperationMessage::new(0, 1, 42, 0, 0, Timestamp::None, vec![splice]);
//! let bytes = msg.try_to_bytes().unwrap();
//! let parsed = MultipleOperationMessage::parse(&bytes).unwrap();
//! assert_eq!(parsed, msg);
//! assert_eq!(parsed.operations[0].data.name(), "SPLICE_REQUEST");
//! ```
//!
//! # How do I...
//!
//! - Open a session and keep it alive with a GPS-epoch time:
//!   [`SingleOperationMessage::new_request`], [`operations::InitRequest`],
//!   [`operations::AliveRequest`], [`time::Time`],
//!   `examples/scheduled_cue.rs`.
//! - Answer a request with a response message:
//!   [`SingleOperationMessage::new_response`], [`operations::InjectResponse`],
//!   `examples/build_splice.rs`.
//! - Send a splice request and a time signal request in one message:
//!   [`MultipleOperationMessage`],
//!   [`operations::splice_request::SpliceRequest`],
//!   [`operations::time_signal_request::TimeSignalRequest`],
//!   `examples/multi_op_round_trip.rs`.
//! - Schedule a message for a UTC time instead of immediately:
//!   [`time::Timestamp`], [`time::UtcTimestamp`],
//!   `examples/scheduled_cue.rs`.
//! - Ask the injector for a segmentation descriptor and a tier:
//!   [`operations::insert_segmentation_descriptor::InsertSegmentationDescriptor`],
//!   [`operations::insert_tier::InsertTier`], `examples/scheduled_cue.rs`.
//! - Carry a ready-made SCTE 35 command image:
//!   [`operations::inject_section_data::InjectSectionData`],
//!   `examples/scheduled_cue.rs`.
//! - Name each operation of a received message:
//!   [`operations::AnyOperation::name`], `examples/multi_op_round_trip.rs`.
//! - Pass an operation with an unknown opID through unchanged:
//!   [`operations::AnySingleOperation`], `examples/build_splice.rs`.
//! - Get an operation type's opID without a literal:
//!   [`traits::OperationDef`], `examples/scheduled_cue.rs`.
//!
//! # Modules
//!
//! Messages: [`single`] ([`SingleOperationMessage`]), [`multi`]
//! ([`MultipleOperationMessage`]).
//!
//! Operations: [`operations`] (one module per operation and the
//! `AnyOperation` / `AnySingleOperation` dispatch), [`traits`]
//! (`OperationDef`, the opID each type carries).
//!
//! Time: [`time`] (`time()`, the schedule time and the four timestamp
//! forms).
//!
//! Shared: [`error`] ([`Error`], [`Result`]).
//!
//! # Feature flags
//!
//! - `std` (default): link the standard library; without it the crate is
//!   `no_std` + `alloc`.
//! - `serde`: `Serialize` (no `Deserialize`) on the public types.
//!
//! # Spec citations
//!
//! ANSI/SCTE 104 2023 §8.2.2 Table 8-1, §8.2.3 Table 8-2, Tables 8-3 and 8-4,
//! §9 and §10 (operations), §12.4 and §12.5 (time); ANSI/SCTE 242-1 2022 §7
//! Table 1 for `channel_mode`. Transcriptions:
//! `private/specs-md/ansi_scte_104_2023.md` and
//! `private/specs-verified/scte/audio/scte-242-1-2022.md`.
#![no_std]
#![cfg_attr(docsrs, feature(doc_cfg))]
#![deny(missing_docs)]

extern crate alloc;

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

pub mod error;
pub mod multi;
pub mod operations;
pub mod single;
pub mod time;
pub mod traits;

pub use error::{Error, Result};
pub use multi::MultipleOperationMessage;
pub use single::SingleOperationMessage;
