//! SMPTE ST 2022-6:2012 HBRMT (SDI over IP): the High Bit Rate Media
//! payload header, parsed and serialised as typed fields.
//!
//! In an ST 2022-6 datagram the HBRMT payload header (§6.4) sits between the
//! RTP fixed header and the SDI media bytes. This crate types every field of
//! it: the video source id (`VSID`, which an ST 2022-7 merge uses to tell
//! redundant paths apart), the frame count, timestamp reference, scrambling,
//! FEC usage and clock frequency, the optional video source format
//! (MAP/FRAME/FRATE/SAMPLE), the optional video timestamp and the optional
//! header extension. The RTP header is `rtp-packet`'s; the SDI payload and
//! ST 2022-5 FEC are out of scope.
//!
//! [`seamless`] is the ST 2022-7 merger: redundant RTP paths in, one RTP
//! stream out, with every unrecoverable loss reported.
//!
//! It depends on `broadcast-core`, `broadcast-common` and `rtp-packet`. Every enum keeps an unknown wire
//! value in a reserved catch-all, so the header round-trips byte for byte,
//! checked against a real HBRMT capture. `no_std` + `alloc`.
//!
//! # Quickstart
//!
//! Build a header carrying a video source format and a timestamp, serialise
//! it and parse it back:
//!
//! ```rust
//! use broadcast_core::{Parse, Serialize};
//! use st2022::{
//!     ClockFrequency, FecUsage, FrameRate, FrameStructure, MapStructure, PayloadHeader,
//!     SampleStructure, Scrambling, TimestampRef, VideoSourceFormat, VideoSourceId,
//!     VideoTimestamp,
//! };
//!
//! let format = VideoSourceFormat {
//!     map: MapStructure::Direct,
//!     frame: FrameStructure::Hd1080p,
//!     frate: FrameRate::Hz60,
//!     sample: SampleStructure::Yuv422At10Bit,
//!     fmt_reserve: 0,
//! };
//! let header = PayloadHeader::new(
//!     VideoSourceId::Primary,
//!     42,
//!     TimestampRef::LockedUtc,
//!     Scrambling::NotScrambled,
//!     FecUsage::ColumnAndRow,
//!     ClockFrequency::Mhz148_5,
//!     0,
//!     Some(format),
//!     Some(VideoTimestamp::from_ticks(0xDEAD_BEEF)),
//!     None,
//! )
//! .unwrap();
//! let bytes = header.try_to_bytes().unwrap();
//! let parsed = PayloadHeader::parse(&bytes).unwrap();
//! assert_eq!(parsed, header);
//! assert_eq!(parsed.video_timestamp_ticks(), Some(0xDEAD_BEEF));
//! ```
//!
//! # How do I...
//!
//! - Parse the payload header that follows the RTP header and print its
//!   fields: [`PayloadHeader`], [`PayloadHeader::video_source_format`],
//!   `examples/parse_hbrmt.rs`.
//! - Build a header for a sender: [`PayloadHeader::new`],
//!   [`VideoSourceId`], [`ClockFrequency`], `examples/build_hbrmt.rs`.
//! - Read the video timestamp in media-clock ticks:
//!   [`PayloadHeader::video_timestamp_ticks`], [`VideoTimestamp`],
//!   `examples/build_hbrmt.rs`.
//! - Walk the header extension's items: [`PayloadHeader::extension_items`],
//!   [`ExtensionItem`], no example yet.
//! - Merge two redundant ST 2022-7 paths into one RTP stream:
//!   [`seamless::SeamlessMerger`], [`seamless::MergeBounds::for_profile`],
//!   `examples/merge_2022_7.rs`.
//!
//! # Modules
//!
//! - [`seamless`]: the ST 2022-7 seamless protection switching merger.
//!
//! [`PayloadHeader`], its field types and [`Error`] are at the crate root.
//!
//! # Feature flags
//!
//! - `std` (default): `std::error::Error` for [`Error`]; without it the crate
//!   is `no_std` + `alloc`.
//! - `serde`: `Serialize` on the header and field enums.
//!
//! # Spec citations
//!
//! SMPTE ST 2022-6:2012 §6.4 (High Bit Rate Media Payload Header), in
//! `private/specs-verified/smpte/st2022/st2022-6-framing.md`; SMPTE ST
//! 2022-7:2019 §4, §6, §7 Table 1 and Annex A for the merger and the `VSID`
//! use, in `private/specs-verified/smpte/st2022/st2022-7-hitless.md`.
#![no_std]
#![forbid(unsafe_code)]
#![deny(missing_docs)]
#![cfg_attr(docsrs, feature(doc_cfg))]

extern crate alloc;

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

mod error;
mod header;
pub mod seamless;

pub use error::*;
pub use header::*;
