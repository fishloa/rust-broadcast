//! Closed-caption `cc_data()` carriage, and the CEA-608 and CEA-708 caption
//! decoders that read it.
//!
//! `cc_data()` is the structure that carries closed captions in the picture
//! user data of MPEG-2, AVC and HEVC video (ETSI TS 101 154 V2.6.1 §B.5,
//! Table B.9, the DVB form of the ATSC A/53 structure). This crate parses it
//! into typed triplets, splits line-21 captions (ANSI/CTA-608-E S-2019) from
//! DTVCC (ANSI/CTA-708-E S-2023), and serialises it back byte for byte. With
//! the `decode` feature, [`decode::Cea608Decoder`] and
//! [`decode::Cea708Decoder`] turn those byte pairs into the caption screen,
//! windows and text a viewer would see.
//!
//! It depends only on `broadcast-core`. Finding `cc_data()` inside a picture's
//! SEI or user data is the caller's job (`broadcast-bitstream` and `transmux`
//! do it); `caption-convert` builds WebVTT, SRT and IMSC cues on top of the
//! decoders. The crate is `no_std` + `alloc`, every parse has a symmetric
//! serialiser, and both decoders are panic-free on arbitrary input.
//!
//! # Quickstart
//!
//! Build a `cc_data()` with one DTVCC triplet and one line-21 triplet,
//! serialise it, parse it back and split the two caption services:
//!
//! ```rust
//! use broadcast_core::{Parse, Serialize};
//! use cc_data::{CcData, CcTriplet, CcType};
//!
//! let cc = CcData {
//!     process_em_data_flag: true,
//!     process_cc_data_flag: true,
//!     additional_data_flag: false,
//!     reserved_byte1: 0xFF,
//!     triplets: vec![
//!         CcTriplet { cc_valid: true, cc_type: CcType::Dtvcc708Start, cc_data_1: 0xC1, cc_data_2: 0x02 },
//!         CcTriplet { cc_valid: true, cc_type: CcType::Ntsc608Field1, cc_data_1: 0x94, cc_data_2: 0x2C },
//!     ],
//! };
//! let bytes = cc.try_to_bytes().unwrap();
//! let back = CcData::parse(&bytes).unwrap();
//! assert_eq!(back, cc);
//! assert_eq!(back.cea608().count(), 1);
//! assert_eq!(back.cea708().count(), 1);
//! ```
//!
//! # How do I...
//!
//! - Parse a `cc_data()` from picture user data: [`CcData`] with
//!   [`broadcast_core::Parse`], `examples/parse_cc_data.rs`.
//! - Build a `cc_data()` and serialise it: [`CcData`], [`CcTriplet`],
//!   [`CcType`] with [`broadcast_core::Serialize`],
//!   `examples/build_cc_data.rs`.
//! - Split line-21 from DTVCC triplets: [`CcData::cea608`],
//!   [`CcData::cea708`], `examples/parse_cc_data.rs`.
//! - Honour `process_cc_data_flag`: [`CcData::processed_triplets`], no
//!   example yet.
//! - Decode a pop-on or roll-up CEA-608 caption from byte pairs:
//!   [`decode::Cea608Decoder::push_pair`], `examples/decode_cea608.rs`.
//! - Decode a CEA-708 Caption Channel Packet to window text:
//!   [`decode::Cea708Decoder::push_packet`], [`decode::Window`],
//!   `examples/decode_cea708.rs`.
//! - Feed parsed `cc_data()` units straight to both decoders, with a DTVCC
//!   packet spanning several access units:
//!   [`decode::Cea608Decoder::push_triplets`],
//!   [`decode::Cea708Decoder::push_triplets`], `examples/decode_cc_data.rs`.
//! - Tell whether a channel or service carried any caption:
//!   [`decode::Cea608Decoder::has_caption_text`],
//!   [`decode::Cea708Decoder::services_seen`], `examples/decode_cc_data.rs`.
//! - Read styled cells (colour, italics, underline) of a 608 screen:
//!   [`decode::Cea608Decoder::screen`], [`decode::Cea608Row::styled_cells`],
//!   no example yet.
//!
//! # Modules
//!
//! The carriage types ([`CcData`], [`CcTriplet`], [`CcType`]) and the crate
//! [`Error`] live at the crate root.
//!
//! - [`decode`] (feature `decode`): the CEA-608 and CEA-708 decoders and their
//!   screen, window and pen model.
//!
//! # Feature flags
//!
//! - `std` (default): link the standard library; without it the crate is
//!   `no_std` + `alloc`.
//! - `decode` (default): the [`decode`] module.
//! - `serde`: `Serialize` on the public types.
//!
//! # Spec citations
//!
//! ETSI TS 101 154 V2.6.1 §B.5 Table B.9
//! (`private/specs-verified/captions/cc-data/ts_101_154/b9-cc-data.md`);
//! ANSI/CTA-608-E and ANSI/CTA-708-E, from the transcriptions under
//! `private/specs-verified/captions/cc-data/decode/`; ANSI/CTA-708.1 S-2022
//! (`private/specs-verified/captions/cta-708/cta-708-1-s2022-3d-extensions.md`
//! §3.2–§3.6) for SetDepth; 47 CFR §79.102 for the 708 decoder model.
//!
//! # What the decoders report
//!
//! [`decode::Cea708Decoder`] counts uninterpreted and truncated C3 commands
//! and hands the counts over through
//! [`decode::Cea708Decoder::take_skipped_counts`], including a truncated
//! SetDepth command. Malformed CCPs and service blocks stay errors of the
//! caller's input, not reports, because no caption state can be recovered from
//! them.
#![no_std]
#![cfg_attr(docsrs, feature(doc_cfg))]
#![deny(missing_docs)]

extern crate alloc;

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

mod cc_data;
#[cfg(feature = "decode")]
#[cfg_attr(docsrs, doc(cfg(feature = "decode")))]
pub mod decode;
mod error;

pub use cc_data::{CcData, CcTriplet, CcType};
pub use error::{Error, Result};
