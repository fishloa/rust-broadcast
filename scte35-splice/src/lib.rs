//! ANSI/SCTE 35 2023r1 splice information (Digital Program Insertion
//! cueing): parse and build `splice_info_section`s with typed commands,
//! typed splice descriptors and the segmentation tables, byte for byte.
//!
//! A `splice_info_section` (table_id `0xFC`, §9.6) carries one splice command
//! (`splice_insert`, `time_signal`, ...) and a loop of splice descriptors
//! (`segmentation_descriptor`, ...) behind an MPEG CRC-32; it is how cable
//! and OTT chains signal ad avails and programme boundaries. The crate also
//! implements the DVB Targeted Advertising profile of SCTE 35 (ETSI TS
//! 103 752-1 V1.2.1: the compact forms and `DVB_DAS_descriptor`) and a
//! live cue tracker for monitors. It transports nothing: the section bytes
//! come from a TS demux (`dvb-si`, `mpeg-ts`), an HLS tag or a DASH `emsg`.
//!
//! It builds on `broadcast-core` (the `Parse`/`Serialize` contract),
//! `broadcast-common` (CRC-32, the 33-bit clock, base64 and hex) and
//! `mpeg-ts` (section reassembly in the tracker). `timed-metadata`,
//! `ssai-runtime`, `playout-runtime`, `compliance-probe` and `media-doctor`
//! are built on it. Every wire type round-trips byte for byte, reserved bits
//! included; an encrypted section's protected region is kept raw. `no_std` +
//! `alloc` without the `std` feature.
//!
//! # Quickstart
//!
//! Build a `time_signal()` section, serialise it and parse it back:
//!
//! ```rust
//! use broadcast_common::clock33::Clock33;
//! use broadcast_core::{Parse, Serialize};
//! use scte35_splice::SpliceInfoSection;
//! use scte35_splice::commands::{AnyCommand, TimeSignal};
//! use scte35_splice::descriptor_loop::SpliceDescriptorLoop;
//! use scte35_splice::time::SpliceTime;
//!
//! let signal = TimeSignal {
//!     splice_time: SpliceTime::at(Clock33::try_new(0x0_0012_3456).unwrap()),
//! };
//! let section = SpliceInfoSection::new_clear(
//!     AnyCommand::TimeSignal(signal),
//!     SpliceDescriptorLoop::new(&[]),
//! );
//! let bytes = section.try_to_bytes().unwrap();
//! assert_eq!(bytes[0], 0xFC);
//!
//! let parsed = SpliceInfoSection::parse(&bytes).unwrap();
//! assert_eq!(parsed, section);
//! assert!(matches!(parsed.clear.unwrap().command, AnyCommand::TimeSignal(_)));
//! ```
//!
//! # How do I...
//!
//! - Parse a `splice_info_section` and match its command:
//!   [`SpliceInfoSection`], [`commands::AnyCommand`],
//!   `examples/parse_splice_insert.rs`.
//! - Walk the descriptor loop and re-serialise byte for byte:
//!   [`SpliceInfoSection::descriptors`], [`broadcast_core::Serialize`],
//!   `examples/round_trip_and_descriptors.rs`.
//! - Build a `time_signal` with a segmentation descriptor:
//!   [`commands::TimeSignal`], [`descriptors::SegmentationDescriptor`],
//!   [`descriptor_loop::SpliceDescriptorLoop`], `examples/build_cues.rs`.
//! - Build a `splice_insert` with a break duration:
//!   [`commands::SpliceInsert`], [`commands::SpliceMode`],
//!   [`time::BreakDuration`], `examples/build_cues.rs`.
//! - Read a segmentation descriptor's type, UPID and duration:
//!   [`descriptors::AnySpliceDescriptor`],
//!   [`descriptors::SegmentationTypeId`],
//!   [`descriptors::SegmentationUpidType`], `examples/build_cues.rs`.
//! - Carry a section as base64 or hex text and read it back:
//!   [`broadcast_common::base64::base64_encode`],
//!   [`broadcast_common::hex::hex_decode`], `examples/build_cues.rs`.
//! - Compute the effective splice PTS (`pts_time` plus `pts_adjustment`,
//!   wrapped at 2^33) and convert ticks to a duration: [`splice_event`],
//!   [`time::ticks_to_duration`], `examples/build_cues.rs`.
//! - Cancel a splice event: [`commands::SpliceInsert::cancel`],
//!   `examples/track_cues.rs`.
//! - Follow open breaks and judge whether a cue is late:
//!   [`SpliceTracker`], [`TrackerLimits`], [`classify_cue_timing`],
//!   `examples/track_cues.rs`.
//! - Read the DVB-TA compact forms or `DVB_DAS_descriptor`:
//!   [`dvb_ta::CompactSpliceInsert`], [`dvb_ta::DvbDasDescriptor`], no
//!   example yet.
//!
//! # Modules
//!
//! Section and timing: [`section`] (`splice_info_section`), [`time`]
//! (`splice_time`, `break_duration`, 90 kHz conversions).
//!
//! Commands and descriptors: [`commands`] (the six commands and
//! [`commands::AnyCommand`]), [`descriptors`] (the five splice descriptors
//! and the segmentation tables), [`descriptor_loop`] (the raw and typed
//! descriptor loop), [`traits`] (the definition traits behind the dispatch
//! enums).
//!
//! Profiles and monitoring: [`dvb_ta`] (DVB Targeted Advertising), [`tracker`]
//! (open-event bookkeeping and cue-timing verdicts).
//!
//! Shared: [`error`] ([`Error`], [`Result`]).
//!
//! # Choosing limits
//!
//! `Limits` here has no `Default`. It offers
//! `for_profile(broadcast_core::Profile)`, a complete preset whose every
//! number is a documented constant, and a typed `with_*` setter per field:
//!
//! | Profile | Sized for |
//! |---|---|
//! | `Embedded` | one program, a few hundred MB of memory, 32-bit or wasm32, few elementary streams (values checked against the 256 MiB budget where exercised, #4834) |
//! | `Device` | single-service playback on a phone, tablet, TV or desktop, about 30 s of read-ahead |
//! | `Server` | a live origin or HLS server carrying several programs |
//! | `Headend` | a whole multiplex with full SI/EPG, up to 2048 PIDs |
//!
//! # Feature flags
//!
//! - `std` (default): link the standard library; without it the crate is
//!   `no_std` + `alloc`.
//! - `serde`: `Serialize` (no `Deserialize`) on the parsed types.
//!
//! # Spec citations
//!
//! ANSI/SCTE 35 2023r1 §9.6 (`splice_info_section`), §9.6.1 Table 7
//! (commands), §10.1 Table 16 (splice descriptors), §10.3.3 Tables 20 to 25
//! (segmentation); ETSI TS 103 752-1 V1.2.1 §5.3.5.16, §6.3.1 and §8.3.3;
//! ISO/IEC 13818-1 for the section CRC-32. Transcriptions:
//! `private/specs-verified/scte/scte35-splice/`.
#![forbid(unsafe_code)]
#![deny(missing_docs)]
#![cfg_attr(docsrs, feature(doc_cfg))]
#![cfg_attr(not(feature = "std"), no_std)]

extern crate alloc;

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

pub mod commands;
pub mod descriptor_loop;
pub mod descriptors;
pub mod dvb_ta;
pub mod error;
pub(crate) mod preset_units;
pub mod section;
pub mod time;
pub mod tracker;
pub mod traits;

pub use error::{Error, Result};

/// Byte width of a 16-bit field.
pub(crate) const U16_LEN: usize = core::mem::size_of::<u16>();
/// Byte width of a 32-bit field.
pub(crate) const U32_LEN: usize = core::mem::size_of::<u32>();
/// Mask of a four-bit nibble.
pub(crate) const NIBBLE_MASK: u8 = 0x0F;
/// Mask of a `splice_event_cancel_indicator` bit.
pub(crate) const CANCEL_INDICATOR_MASK: u8 = 0x80;
/// Copy `N` big-endian bytes at `offset` into an array.
pub(crate) fn be<const N: usize>(bytes: &[u8], offset: usize) -> Result<[u8; N]> {
    bytes
        .get(offset..offset + N)
        .and_then(|s| s.first_chunk::<N>())
        .copied()
        .ok_or(Error::BufferTooShort(
            broadcast_core::error::BufferTooShort::new(
                offset + N,
                bytes.len(),
                "fixed-width big-endian field",
            ),
        ))
}
pub use section::{ClearPayload, SpliceInfoSection};
pub use tracker::{
    CueTiming, NoCue, SpliceEvent, SpliceObservation, SpliceSanity, SpliceTracker, TrackerLimits,
    classify_cue_timing, judge_splice_time, kind_label, splice_event,
};
pub use traits::{CommandDef, SpliceDescriptorDef};
