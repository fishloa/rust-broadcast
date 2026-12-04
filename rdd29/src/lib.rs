//! SMPTE RDD 29:2019 Dolby Atmos bitstream: frame and element framing plus
//! bed and object rendering metadata.
//!
//! RDD 29 discloses the frame-based Dolby Atmos bitstream that moves a
//! cinema Atmos programme: per frame, one `ATMOSFrame` element (§4.2)
//! holding bed definitions (`BedDefinition1`, §4.3: channel layouts), object
//! definitions (`ObjectDefinition1`, §4.4: 3D pan metadata per sub-block) and
//! audio data elements (`AudioDataDLC`, §4.5). This crate reads and builds
//! that framing and metadata, with the Plex (§3.4) and relative distance
//! (§3.2) codings; the Dolby Lossless Coding payload stays opaque bytes, and
//! nothing is rendered or mixed. Unknown element IDs round-trip as
//! [`AnyElement::Unknown`].
//!
//! It depends only on `broadcast-core`. Every element round-trips byte for
//! byte. `no_std` + `alloc`.
//!
//! # Quickstart
//!
//! Build a frame with one bed channel and its audio, serialise it and parse
//! it back:
//!
//! ```rust
//! use broadcast_core::{Parse, Serialize};
//! use rdd29::{
//!     AnyElement, AtmosFrame, AudioDataDlc, BedChannel, BedDefinition1, BitDepth, ChannelId,
//!     FrameRate, SampleRate,
//! };
//!
//! let bed = BedDefinition1::new(
//!     1,
//!     vec![BedChannel {
//!         channel_id: ChannelId::LeftScreen,
//!         audio_data_id: 10,
//!     }],
//! );
//! let dlc = AudioDataDlc::new(10, &[0xDE, 0xAD, 0xBE, 0xEF]).unwrap();
//! let frame = AtmosFrame::new(
//!     SampleRate::Hz48000,
//!     BitDepth::Bits24,
//!     FrameRate::Fps24,
//!     1,
//!     vec![AnyElement::BedDefinition1(bed), AnyElement::AudioDataDlc(dlc)],
//! );
//! let bytes = frame.try_to_bytes().unwrap();
//! assert_eq!(AtmosFrame::parse(&bytes).unwrap(), frame);
//! ```
//!
//! # How do I...
//!
//! - Build a frame with a bed and its channels' audio: [`AtmosFrame::new`],
//!   [`BedDefinition1`], [`AudioDataDlc`], `examples/build_atmos_frame.rs`.
//! - Describe a panned object: [`ObjectDefinition1`], [`PanSubBlock`],
//!   [`PanInfo`], [`AudioDescription`], `examples/build_atmos_frame.rs`.
//! - Parse a frame and walk its elements: [`AtmosFrame`], [`AnyElement`],
//!   `examples/parse_atmos_frame.rs`.
//! - Carry coded audio as an opaque DLC payload and get it back unchanged:
//!   [`AudioDataDlc`], `examples/parse_atmos_frame.rs`.
//! - Turn a coded object position or spread into a 0 to 1 value:
//!   [`distance::distance_xy`], [`distance::distance_z`], no example yet.
//!
//! # Modules
//!
//! - [`distance`]: the §3.2 relative distance decoding for object positions
//!   and spread.
//!
//! The frame, element, bed, object and audio data types and [`Error`] are at
//! the crate root.
//!
//! # Feature flags
//!
//! - `std` (default): link the standard library; without it the crate is
//!   `no_std` + `alloc`.
//! - `serde`: `Serialize` and `Deserialize` on the public types.
//!
//! # Spec citations
//!
//! SMPTE RDD 29:2019 §3.2, §3.4, §4.2 to §4.5 and Table 1 (element IDs),
//! transcribed in `private/specs-verified/smpte/rdd29/rdd29.md`.
#![cfg_attr(not(feature = "std"), no_std)]
#![cfg_attr(docsrs, feature(doc_cfg))]
#![deny(missing_docs)]

extern crate alloc;

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

mod atmos_frame;
mod audio_data_dlc;
mod bed_definition;
pub mod distance;
mod element;
mod error;
mod frame_rate;
mod object_definition;
mod plex;
mod util;

pub use atmos_frame::{ATMOS_VERSION, AtmosFrame, BitDepth, SampleRate};
pub use audio_data_dlc::AudioDataDlc;
pub use bed_definition::{BedChannel, BedDefinition1, ChannelId};
pub use element::{
    AnyElement, ELEMENT_ID_ATMOS_FRAME, ELEMENT_ID_AUDIO_DATA_DLC, ELEMENT_ID_BED_DEFINITION1,
    ELEMENT_ID_OBJECT_DEFINITION1, ElementId,
};
pub use error::{Error, Result};
pub use frame_rate::FrameRate;
pub use object_definition::{
    AudioDescription, DecorCoefPrefix, MAX_KNOWN_ZONES, ObjectDefinition1, ObjectSpreadMode,
    PanInfo, PanSubBlock, ZoneGain, ZoneId,
};
pub use plex::PLEX_MAX_VALUE;
