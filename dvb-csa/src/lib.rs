//! Pure-Rust DVB Common Scrambling Algorithm (CSA2), the cipher underneath
//! conditional access on DVB-S, DVB-T and DVB-C. It scrambles and descrambles
//! MPEG-2 transport stream payloads (ISO/IEC 13818-1 section 2.4.3.3, with the
//! even/odd key signalling of ETSI TS 100 289) under an 8-byte
//! [`ControlWord`]. DVB-CSA has no public specification, so correctness rests
//! on byte-exact agreement with libdvbcsa 1.1.0 known-answer vectors, not on a
//! round trip.
//!
//! It builds on `mpeg-ts` for the TS header and adaptation-field decode; it
//! never obtains control words (see `dvb-simulcrypt` for head-end CW/ECM
//! framing and `dvb-ci-runtime` for the CAM route) and implements neither CSA3
//! nor any other scheme. `no_std` without `std` and without `alloc`; an optional
//! bitsliced path processes 64 independent payloads per pass.
//!
//! # Quickstart
//!
//! Scramble and descramble a whole TS packet in place, with the key parity
//! written into `transport_scrambling_control`:
//!
//! ```rust
//! use dvb_csa::ts::{KeyParity, descramble_ts_packet, scramble_ts_packet};
//! use dvb_csa::ControlWord;
//!
//! let cw = ControlWord::from_bytes([0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08]);
//! let mut packet = [0xAA_u8; 188];
//! packet[..4].copy_from_slice(&[0x47, 0x01, 0x00, 0x10]);
//! let clear = packet;
//!
//! scramble_ts_packet(&cw, KeyParity::Even, &mut packet)?;
//! assert_ne!(packet[4..], clear[4..]);
//! descramble_ts_packet(&cw, KeyParity::Even, &mut packet)?;
//! assert_eq!(packet, clear);
//! # Ok::<(), dvb_csa::Error>(())
//! ```
//!
//! # How do I...
//!
//! - Scramble or descramble a raw payload: [`scramble`], [`descramble`],
//!   `examples/scramble_file.rs`, `examples/descramble_file.rs`.
//! - Scramble a TS packet and set the even/odd flag: [`ts::scramble_ts_packet`],
//!   [`ts::KeyParity`], `examples/key_parity.rs`.
//! - Descramble a TS packet and handle a wrong-parity packet:
//!   [`ts::descramble_ts_packet`], [`Error`], `examples/key_parity.rs`.
//! - Process a whole capture in bounded memory: [`ts::descramble_ts_packet`],
//!   `examples/descramble_file.rs`.
//! - Build a control word: [`ControlWord`], `examples/key_parity.rs`.
//! - Scramble many payloads at once (feature `bitsliced`):
//!   [`bitsliced::scramble_batch`], `examples/scramble_batch.rs`.
//!
//! # Modules
//!
//! Cipher: [`csa`] (payload scramble and descramble), [`key`] (the control
//! word), [`bitsliced`] (the 64-lane batch fast path, feature `bitsliced`).
//!
//! Transport stream layer: [`ts`] (packet-level scrambling and key parity).
//!
//! Shared vocabulary: [`error`] (typed errors).
//!
//! # Feature flags
//!
//! - `std` (default): `std::error::Error` on [`Error`]; enables `mpeg-ts/std`.
//! - `bitsliced`: adds [`bitsliced`], the 64-lane batch path, bit-exact with
//!   the scalar path.
//!
//! # Spec citations
//!
//! ISO/IEC 13818-1 section 2.4.3.3 (`transport_scrambling_control`) and section
//! 2.4.3.4 (adaptation field); ETSI TS 100 289 V1.1.1 section 5.1 Table 1
//! (even/odd values only; the CSA3 cipher it describes is not implemented). The
//! CSA2 algorithm itself is reverse-engineered and cited to no document.
#![cfg_attr(not(feature = "std"), no_std)]
#![cfg_attr(docsrs, feature(doc_cfg))]
#![deny(missing_docs)]

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

#[cfg(feature = "bitsliced")]
#[cfg_attr(docsrs, doc(cfg(feature = "bitsliced")))]
pub mod bitsliced;
mod block;
pub mod csa;
pub mod error;
pub mod key;
mod stream;
mod tables;
pub mod ts;
mod zeroize;

pub use csa::{descramble, scramble};
pub use error::Error;
pub use key::ControlWord;
