//! SMPTE ST 337:2015 data bursts: the framing that carries non-PCM audio
//! and data (AC-3, E-AC-3, DTS and the like) inside the sample words of an
//! AES3 serial digital audio interface.
//!
//! A burst is a preamble (`Pa`/`Pb` sync words, the `Pc` info word with
//! `data_type`, `data_mode`, `error_flag`, `data_type_dependent` and
//! `data_stream_number`, the `Pd` length code, and `Pe`/`Pf` when the
//! extended data type is used; §7.1, §7.2) followed by an opaque payload.
//! This crate parses and builds bursts once the AES3 words are available as
//! bytes (16-bit words, little-endian, as an SDI embedder or an S/PDIF
//! capture presents them). The `data_type` to codec registry (SMPTE ST 338)
//! is not held, so `data_type` stays a validated number; only the 16-bit
//! `data_mode` is supported; the AES3 physical layer and IEC 61937 are out of
//! scope.
//!
//! It depends only on `broadcast-core`. The preamble is validated on parse
//! and the round trip is byte-exact, checked against a real E-AC-3 burst.
//! `no_std` + `alloc`.
//!
//! # Quickstart
//!
//! Wrap a payload in a burst, serialise it and parse it back:
//!
//! ```rust
//! use broadcast_core::{Parse, Serialize};
//! use st337::{Burst, DataMode};
//!
//! let payload = [0xDE, 0xAD, 0xBE, 0xEF];
//! let burst = Burst::new(1, DataMode::Mode16, false, 0, 0, None, &payload).unwrap();
//! let bytes = burst.try_to_bytes().unwrap();
//! let parsed = Burst::parse(&bytes).unwrap();
//! assert_eq!(parsed, burst);
//! assert_eq!(parsed.preamble.length_code, 32);
//! ```
//!
//! # How do I...
//!
//! - Wrap a payload in a burst, with `length_code` computed for me:
//!   [`Burst::new`], [`DataMode`], `examples/build_burst.rs`.
//! - Parse a burst and read its preamble: [`Burst`], [`Burst::preamble`],
//!   `examples/parse_burst.rs`.
//! - Carry a real E-AC-3 frame and get the same bytes back: [`Burst::new`],
//!   [`Burst::payload`], `examples/parse_burst.rs`.
//! - Use the extended data type (`Pe`/`Pf`): [`ExtendedPreamble`],
//!   [`EXTENDED_DATA_TYPE_MARKER`], [`BurstPreamble`],
//!   `examples/extended_burst.rs`.
//!
//! # Modules
//!
//! The crate has no public modules: [`Burst`], [`BurstPreamble`],
//! [`ExtendedPreamble`], [`DataMode`], the sync words and field bounds, and
//! [`Error`] are at the crate root.
//!
//! # Feature flags
//!
//! - `std` (default): link the standard library; without it the crate is
//!   `no_std` + `alloc`.
//! - `serde`: `Serialize` and `Deserialize` on the public types.
//!
//! # Spec citations
//!
//! SMPTE ST 337:2015 §7.1 and §7.2 (burst and preamble), Table 6 (`Pe`/`Pf`)
//! and Table 8 (`data_mode`), transcribed in
//! `private/specs-verified/smpte/st337/st337.md`.
#![cfg_attr(not(feature = "std"), no_std)]
#![cfg_attr(docsrs, feature(doc_cfg))]
#![deny(missing_docs)]

extern crate alloc;

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

mod burst;
mod error;

pub use burst::{
    Burst, BurstPreamble, DataMode, EXTENDED_DATA_TYPE_MARKER, ExtendedPreamble, MAX_5_BIT_FIELD,
    MAX_DATA_STREAM_NUMBER, MAX_LENGTH_CODE_BITS, SYNC_WORD_PA, SYNC_WORD_PB,
};
pub use error::{Error, Result};
