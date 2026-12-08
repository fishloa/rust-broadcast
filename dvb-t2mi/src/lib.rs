//! DVB-T2 Modulator Interface (T2-MI) packet and payload parser and builder
//! (ETSI TS 102 773 V1.4.1): the 6-byte packet header, all 12 packet types of
//! Table 1 as typed payloads, the Annex A CRC-32, L1-pre and L1-post signalling
//! (ETSI EN 302 755 §7.2) and the individual-addressing functions of ETSI
//! TS 101 191 §6.1. It sits above `mpeg-ts` (TS framing) and `dvb-bbframe`
//! (BBFrame extraction) and below `dvb-tools` (`dvb-tools t2mi`) and
//! `dvb-stream`; it depends on `broadcast-common`, `broadcast-core` and, with
//! the `ts` feature, on those two crates.
//!
//! Payload views borrow the input, every type has a symmetric `Serialize`, and
//! the crate is `no_std` + `alloc` without the `std` feature. Reserved (RFU)
//! bits are rejected with [`Error::ReservedBits`] except in individual
//! addressing, which keeps its leading RFU byte verbatim.
//!
//! # Quickstart
//!
//! Pump a real T2-MI capture (T2-MI on PID `0x0040`; the fixture path is
//! relative to the crate root) and get typed payloads:
//!
//! ```rust
//! # #[cfg(all(feature = "ts", feature = "std"))] {
//! use dvb_t2mi::payload::AnyPayload;
//! use dvb_t2mi::pump::T2miPump;
//! use mpeg_ts::pid::Pid;
//! use mpeg_ts::reader::PacketReader;
//! use mpeg_ts::resync::ResyncConfig;
//! use std::fs::File;
//! use std::num::NonZeroUsize;
//!
//! let file = File::open("../fixtures/t2mi/colombia-capital-t2mi.ts").unwrap();
//! let read_chunk = NonZeroUsize::new(1 << 20).unwrap();
//! let mut pump = T2miPump::new(Pid::try_new(0x0040).unwrap());
//! let (mut bbframes, mut l1) = (0u32, 0u32);
//! for packet in PacketReader::new(file, read_chunk, ResyncConfig::standard()) {
//!     let packet = packet.unwrap();
//!     for event in pump.feed_ts(&packet) {
//!         match event.payload() {
//!             Ok(AnyPayload::Bbframe(_)) => bbframes += 1,
//!             Ok(AnyPayload::L1Current(_)) => l1 += 1,
//!             _ => {}
//!         }
//!     }
//! }
//! assert!(bbframes > 0 && l1 > 0);
//! assert_eq!(pump.stats().crc_failures, 0);
//! # }
//! ```
//!
//! # How do I...
//!
//! - Parse one packet header: [`packet::Header`], `examples/parse_header.rs`.
//! - Pump T2-MI packets out of a TS capture: [`pump::T2miPump`],
//!   `examples/pump_capture.rs`.
//! - Pump an un-encapsulated `.t2mi` byte stream: [`pump::T2miPump::raw`] with
//!   [`pump::RawLimits`] and [`pump::T2miPump::feed_raw`], no example yet.
//! - Recover the inner transport stream from BBFrames:
//!   [`inner_ts::InnerTsRecovery`], `examples/recover_inner_ts.rs`.
//! - Restrict recovery to one PLP: [`inner_ts::InnerTsRecovery::new_for_plp`],
//!   no example yet.
//! - Decode L1-pre signalling: [`payload::l1_current::L1CurrentPayload`],
//!   `examples/l1_and_timestamp.rs`.
//! - Read a DVB-T2 timestamp: [`payload::timestamp::T2TimestampPayload`],
//!   `examples/l1_and_timestamp.rs`.
//! - Decode a private packet type: [`payload::PayloadRegistry`] with
//!   [`pump::T2miEvent::payload_with`], no example yet.
//! - Check a packet's CRC-32: [`crc::validate_crc`], no example yet.
//!
//! # Modules
//!
//! Packet layer: [`packet`] (header and `PacketType`), [`crc`] (Annex A
//! CRC-32), [`error`] (typed errors), [`traits`] (`PayloadDef`).
//!
//! Payloads: [`payload`] (`AnyPayload` and the registry for private types), with
//! one submodule per packet type: [`payload::bbframe`], [`payload::aux_iq`],
//! [`payload::arbitrary_cells`], [`payload::l1_current`], [`payload::l1_future`],
//! [`payload::p2_bias`], [`payload::timestamp`],
//! [`payload::individual_addressing`], [`payload::fef_null`],
//! [`payload::fef_iq`], [`payload::fef_composite`], [`payload::fef_subpart`];
//! [`payload::l1`] holds the L1-pre and L1-post structures and their coded-value
//! enums, [`payload::any`] the dispatch enum and [`payload::registry`] the
//! private-type registry.
//!
//! TS front door (feature `ts`): [`pump`] (PID-filtered reassembly and CRC
//! validation), [`ts`] (packet reassembler), [`inner_ts`] (inner TS recovery).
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
//! - `std` (default): links `std`; off gives `no_std` + `alloc`.
//! - `ts` (default): [`pump`], [`ts`] and [`inner_ts`]; pulls in `bytes`,
//!   `mpeg-ts` and `dvb-bbframe`.
//! - `serde`: serialize-only `serde::Serialize` on header and payload types.
//! - `jiff`: `T2TimestampPayload::emission_time_utc` returning
//!   `jiff::Timestamp`.
//! - `yoke`: `yoke::Yokeable` on the zero-copy payload views.
//!
//! # Spec citations
//!
//! ETSI TS 102 773 V1.4.1 §5.1 (packet header), §5.2.1 to §5.2.12 (the 12 packet
//! types), Annex A (CRC-32); ETSI TS 101 191 V1.4.1 §6.1 (individual addressing
//! functions); ETSI EN 302 755 V1.4.1 §7.2 (L1-pre and L1-post). Transcriptions:
//! `private/specs-verified/dvb/dvb-t2mi/`.
#![deny(missing_docs)]
#![cfg_attr(not(feature = "std"), no_std)]
#![cfg_attr(docsrs, feature(doc_cfg))]

extern crate alloc;

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

pub mod crc;
pub mod error;
pub mod packet;
pub mod payload;
pub mod traits;

#[cfg(feature = "ts")]
pub mod pump;

#[cfg(feature = "ts")]
pub mod ts;

#[cfg(feature = "ts")]
pub mod inner_ts;

pub use error::{Error, Result};
