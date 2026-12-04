//! DVB-S2 / S2X / T2 Base-Band Frame (BBFRAME) header parser and builder, ISSY
//! decoding and Transport Stream user-packet extraction in Normal and High
//! Efficiency Mode. Standards: ETSI EN 302 755 V1.4.1 (§5.1.6 to §5.1.8,
//! Annexes C and F) and ETSI EN 302 307-1 V1.4.1 (§5.1.4, Annex D); S2X
//! (EN 302 307-2) is header fields only.
//!
//! The crate sits on `broadcast-common` and `broadcast-core` and is consumed by
//! `dvb-t2mi`, whose `InnerTsRecovery` drives it. It is `no_std` + `alloc`
//! without the `std` feature and does no I/O. An HEM frame with `MATYPE.NPD` set
//! yields no output and bumps [`packet::CarryOverStats::npd_unsupported`]: check
//! that counter before assuming full coverage of a DVB-S2 capture. GSE payloads
//! are not parsed.
//!
//! # Quickstart
//!
//! Build a BBHEADER, parse it back and derive the user-packet stride:
//!
//! ```rust
//! use dvb_bbframe::header::{BBHEADER_LEN, Bbheader, Matype, Mode, TsGs};
//! use dvb_bbframe::packet::nm_stride_bytes;
//!
//! let hdr = Bbheader {
//!     matype: Matype { ts_gs: TsGs::Ts, sis: true, ccm: true, issyi: false, npd: false, ext: 0, isi: 0 },
//!     upl: 1504, sync: 0x47, dfl: 1504, syncd: 0, mode: Mode::Normal, issy_in_header: None,
//! };
//! let bytes = hdr.serialize()?;
//! assert_eq!(bytes.len(), BBHEADER_LEN);
//! assert_eq!(Bbheader::parse(&bytes)?, hdr);
//! assert_eq!(nm_stride_bytes(&hdr), Some(188));
//! # Ok::<(), dvb_bbframe::Error>(())
//! ```
//!
//! # How do I...
//!
//! - Parse one BBHEADER: [`header::Bbheader`], `examples/parse_bbheader.rs`.
//! - Build and serialise a BBHEADER: [`header::Bbheader::serialize`],
//!   `examples/build_bbheader.rs`.
//! - Recover inner TS packets per PLP: [`pump::BbframePump`],
//!   `examples/extract_ts.rs`.
//! - Walk the BBFrames of a capture: [`header::Bbheader`],
//!   `examples/walk_capture.rs`.
//! - Find the user-packet stride of a Normal Mode frame:
//!   [`packet::nm_stride_bytes`], `examples/build_bbheader.rs`.
//! - Iterate user packets or carry them over frame boundaries:
//!   [`packet::CarryOverExtractor`] and [`packet::up_iter`], no example yet.
//! - Decode an ISSY field: [`issy::decode_issy_short`] and
//!   [`issy::decode_issy_long`], no example yet.
//! - Check the BBHEADER CRC-8: [`crc::crc8`], `examples/parse_bbheader.rs`.
//!
//! # Modules
//!
//! Header and framing: [`header`] (BBHEADER, MATYPE, mode), [`crc`] (CRC-8),
//! [`issy`] (input stream synchroniser field).
//!
//! User packets: [`packet`] (stride, iterators, carry-over extraction), [`pump`]
//! (multi-PLP extraction).
//!
//! Shared vocabulary: [`error`] (typed errors).
//!
//! # Feature flags
//!
//! - `std` (default): links `std`; off gives `no_std` + `alloc`.
//! - `serde`: serialize-only `serde::Serialize` on header and ISSY types.
//! - `yoke`: `yoke::Yokeable` on the zero-copy user-packet iterators.
//!
//! # Spec citations
//!
//! ETSI EN 302 755 V1.4.1 §5.1.6 (per-UP CRC-8), §5.1.7 (BBHEADER, High
//! Efficiency Mode), §5.1.8 (user-packet carriage), Annex C (ISSY), Annex F
//! (CRC-8); ETSI EN 302 307-1 V1.4.1 §5.1.4 (BBHEADER), Annex D (ISSY);
//! ISO/IEC 13818-1 §2.4.3.2 (Transport Error Indicator). Transcriptions:
//! `private/specs-verified/dvb/dvb-bbframe/`.
#![deny(missing_docs)]
#![cfg_attr(not(feature = "std"), no_std)]
#![cfg_attr(docsrs, feature(doc_cfg))]

extern crate alloc;

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

pub mod crc;
pub mod error;
pub mod header;
pub mod issy;
pub mod packet;
pub mod pump;

pub use error::{Error, Result};
