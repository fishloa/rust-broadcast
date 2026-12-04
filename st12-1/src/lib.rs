//! SMPTE ST 12-1:2014 Linear Time Code (LTC): parse and build the 80-bit
//! LTC codeword.
//!
//! LTC is the timecode professional video and audio equipment exchanges as
//! an audio-rate signal. This crate takes the already-demodulated 10-byte
//! codeword (§9.2) and returns typed fields: the BCD time address, the
//! drop-frame and colour-frame flags, the four rate-dependent flag bits, the
//! eight 4-bit binary groups and the sync word; it builds the same 10 bytes
//! from those fields. The codeword carries no frame rate, so rate-dependent
//! meanings (§8.4, Table 3) are resolved against a caller-supplied
//! [`FrameRate`]. The biphase-mark audio waveform, VITC, ST 12-2 (timecode
//! in ANC packets, whose container is `st291`) and ST 12-3 are out of scope.
//!
//! It depends only on `broadcast-core` and `broadcast-common`. Parsing is
//! strict (every BCD digit, field maximum and the sync word are checked) and
//! the round trip is byte-exact. `no_std` with no allocation.
//!
//! # Quickstart
//!
//! Build a codeword, serialise it and parse it back:
//!
//! ```rust
//! use broadcast_core::{Parse, Serialize};
//! use st12_1::{FrameRate, LtcFrame};
//!
//! let frame = LtcFrame {
//!     hours: 1,
//!     minutes: 23,
//!     seconds: 45,
//!     frames: 13,
//!     drop_frame_flag: false,
//!     color_frame_flag: true,
//!     flag_bit_27: true,
//!     flag_bit_43: true,
//!     flag_bit_58: false,
//!     flag_bit_59: true,
//!     user_bits: [1, 2, 3, 4, 5, 6, 7, 8],
//! };
//! let mut bytes = [0u8; st12_1::FRAME_LEN];
//! frame.serialize_into(&mut bytes).unwrap();
//! let parsed = LtcFrame::parse(&bytes).unwrap();
//! assert_eq!(parsed, frame);
//! assert!(parsed.validate_for_rate(FrameRate::Fps25).is_ok());
//! ```
//!
//! # How do I...
//!
//! - Read the time address and flags from a codeword: [`LtcFrame`] with
//!   [`broadcast_core::Parse`], `examples/parse_frame.rs`.
//! - Build a codeword from a time address and user bits: [`LtcFrame`] with
//!   [`broadcast_core::Serialize`], [`FRAME_LEN`], `examples/build_frame.rs`.
//! - Resolve the rate-dependent flag bits (polarity correction, binary group
//!   usage): [`LtcFrame::polarity_correction`],
//!   [`LtcFrame::binary_group_flags`], [`BinaryGroupFlags::usage`],
//!   `examples/parse_frame.rs`.
//! - Check the frame number against a frame rate's bound:
//!   [`LtcFrame::validate_for_rate`], [`FrameRate`],
//!   `examples/parse_frame.rs`.
//!
//! # Modules
//!
//! The crate has no public modules: [`LtcFrame`], [`FrameRate`],
//! [`BinaryGroupFlags`], [`BinaryGroupUsage`], the field bounds and
//! [`Error`] are at the crate root.
//!
//! # Feature flags
//!
//! - `std` (default): link the standard library; without it the crate is
//!   `no_std` and allocates nothing.
//! - `serde`: `Serialize` and `Deserialize` on the public types.
//!
//! # Spec citations
//!
//! SMPTE ST 12-1:2014 §8.1 to §8.5 (numeric code, flags, Table 1 binary group
//! usage) and §9.2 (LTC codeword, Tables 2 to 4, sync word), transcribed in
//! `private/specs-verified/smpte/st12-1/`.
#![cfg_attr(not(feature = "std"), no_std)]
#![cfg_attr(docsrs, feature(doc_cfg))]
#![deny(missing_docs)]

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

mod error;
mod frame;

pub use error::{Error, Result};
pub use frame::{
    BinaryGroupFlags, BinaryGroupUsage, FRAME_LEN, FrameRate, LtcFrame, MAX_BINARY_GROUP,
    MAX_FRAMES, MAX_HOURS, MAX_MINUTES_SECONDS, SYNC_WORD,
};
