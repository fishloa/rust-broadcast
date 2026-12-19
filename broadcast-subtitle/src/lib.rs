//! Timed subtitle events for a player: DVB bitmap subtitles (ETSI EN 300 743
//! V1.6.1, segments in a subtitle PES data field) and teletext subtitles
//! (ETSI EN 300 706 V1.2.1 pages carried per ETSI EN 301 775 V1.2.1) as one
//! vocabulary of `Show` and `Clear` events, each stamped with the 90 kHz PTS
//! of the PES that completed the display set or page.
//!
//! # Quickstart
//!
//! ```rust
//! use broadcast_subtitle::{SubtitleSource, SubtitleLimits};
//! use broadcast_core::Profile;
//!
//! let source = SubtitleSource::Dvb {
//!     composition_page_id: 1,
//!     ancillary_page_id: 1,
//! };
//! let limits = SubtitleLimits::for_profile(Profile::Device);
//! assert_eq!(limits.max_pending_events, 16);
//! # let _ = source;
//! ```
//!
//! # Feature flags
//!
//! - `std` (default): links `std`; DVB progressive pixel blocks are inflated
//!   (through `dvb-subtitle/std`, `flate2`). Without it the crate is
//!   `#![no_std]` and needs only `alloc`.
//!
//! # Spec citations
//!
//! ETSI EN 300 743 V1.6.1: §5 (subtitle decoder model), §6.2 Table 3 (PES
//! data field), §7.2.2 `page_time_out`, §7.2.5 object data, §8.3 order of
//! delivery (`private/specs-verified/dvb/dvb-subtitle/tables/en_300_743/`).
//! ETSI EN 301 775 V1.2.1 §4.4.1 Table 1 and §4.5 (teletext PES data field);
//! ETSI EN 300 706 V1.2.1 §7.2.1 page termination, §12.2 Table 26 spacing
//! attributes (`private/specs-verified/dvb/timed-metadata/teletext-subtitles.md`
//! and `teletext-spacing-attributes.md`). ETSI EN 300 468 V1.20.1 §6.2.41
//! Table 26 (subtitling_descriptor) and §6.2.43 Table 102 (teletext_descriptor).
#![no_std]
#![cfg_attr(docsrs, feature(doc_cfg))]
#![deny(missing_docs)]

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

extern crate alloc;

mod decoder;
mod error;
mod event;
mod limits;
mod source;

pub use decoder::SubtitleDecoder;
pub use error::{Error, Result};
pub use event::{DisplaySize, Item, Span, SubtitleEvent};
pub use limits::SubtitleLimits;
pub use source::SubtitleSource;
