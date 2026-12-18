//! PES (Packetized Elementary Stream) packets with PTS/DTS: the layer
//! between MPEG-2 Transport or Program Stream packets and an elementary-stream
//! consumer, per ITU-T H.222.0 v9 (08/2023) / ISO/IEC 13818-1 §2.4.3.6 and
//! §2.4.3.7. It reassembles PES packets from transport payloads, parses every
//! field of the PES header (flags, PTS/DTS, ESCR, ES rate, DSM trick mode,
//! CRC, PES extension, P-STD buffer) and re-serializes a packet
//! byte-for-byte.
//!
//! It sits above `mpeg-ts` (whose payloads it is fed) and below `mpeg-ps`,
//! `transmux`, `dvb-subtitle`, `caption-convert`, `ts-fix` and
//! `media-doctor`; it depends only on `broadcast-core`, `broadcast-common`
//! and `thiserror`. Parsed packets borrow their input, the crate is `no_std` +
//! `alloc`, does no I/O, and every limit (the largest PES a
//! [`PesAssembler`] buffers) is the caller's. It does not parse the
//! elementary stream inside, and rejects MPEG-1 PES headers with
//! [`Error::BadHeaderMarker`].
//!
//! # Quickstart
//!
//! Parse a PES packet, read its PTS, re-serialize it byte-exact, and
//! reassemble it from two transport payload chunks:
//!
//! ```
//! use broadcast_core::{Parse, Serialize};
//! use mpeg_pes::{PesAssembler, PesPacket, StreamId};
//!
//! let bytes = [
//!     0x00, 0x00, 0x01, 0xE0, 0x00, 0x0A, 0x80, 0x80, 0x05,
//!     0x21, 0x00, 0x05, 0xBF, 0x21,
//!     0xAA, 0xBB,
//! ];
//! let packet = PesPacket::parse(&bytes)?;
//! assert_eq!(packet.stream_id, StreamId::new(0xE0));
//! assert!(packet.stream_id.is_video());
//! let pts = packet.header.as_ref().and_then(|h| h.pts).expect("a PTS");
//! assert_eq!(pts.ticks(), 90_000);
//! assert_eq!(packet.payload, &[0xAA, 0xBB]);
//! assert_eq!(packet.try_to_bytes()?, bytes);
//!
//! let mut assembler = PesAssembler::new(1 << 20);
//! assembler.feed(true, &bytes[..8], None);
//! assembler.feed(false, &bytes[8..], None);
//! assert_eq!(assembler.pop().as_deref(), Some(&bytes[..]));
//! assert!(assembler.take_damage().is_empty());
//! # Ok::<(), mpeg_pes::Error>(())
//! ```
//!
//! # How do I...
//!
//! - Parse one PES packet and read its `stream_id`: [`PesPacket::parse`],
//!   [`StreamId`], `examples/parse_pes_packet.rs`.
//! - Reassemble PES packets from one PID's transport payloads:
//!   [`PesAssembler`], `examples/extract_pts.rs`.
//! - Read the PTS timeline of a capture: [`PesPacket`] `header.pts`,
//!   `examples/extract_pts.rs`.
//! - Build a PES packet with PTS/DTS, ESCR and a trick mode and round-trip
//!   it: [`PesPacket::serialize_into`], [`Escr`], [`TrickMode`],
//!   `examples/build_pes_header.rs`.
//! - Encode or decode a 5-byte PTS or DTS field: [`Pts::to_field_bytes`],
//!   [`Dts::from_field_bytes`]; no example yet.
//! - Keep a packet whose declared length ran past the bytes received:
//!   [`PesPacket::parse_unit`], [`Truncation`]; no example yet.
//! - Write an unbounded video PES (`PES_packet_length` 0): [`PesLength`],
//!   [`PesPacket::set_unbounded_length`]; no example yet.
//! - Tell from a first transport packet whether a PTS follows:
//!   [`PesPacket::announces_pts`]; no example yet.
//!
//! # Modules
//!
//! The crate has no public modules: every item is exported at the root. By
//! area:
//!
//! - Packets: [`PesPacket`], [`PesHeader`], [`PesLength`], [`Truncation`],
//!   [`PACKET_START_CODE_PREFIX`].
//! - Header fields: [`Pts`], [`Dts`], [`Escr`], [`EsRate`], [`TrickMode`],
//!   [`AdditionalCopyInfo`], [`ScramblingControl`], [`PStdBuffer`],
//!   [`ProgramPacketSequenceCounter`], [`PesExtension`],
//!   [`PesExtensionField`].
//! - Stream ids: [`StreamId`], [`STREAM_ID_EXTENSION_AVS3_VIDEO`],
//!   [`STREAM_ID_EXTENSION_AVS3_AUDIO`].
//! - Reassembly: [`PesAssembler`] (completed PES packets from `pop`, end of stream from `flush`, losses from `take_damage`).
//! - Errors: [`Error`], [`Result`].
//!
//! # Feature flags
//!
//! - `std` (default): links `std` (`std::error::Error`); off gives `no_std` +
//!   `alloc`.
//! - `serde`: `serde::Serialize` on the public types.
//!
//! # Spec citations
//!
//! - ITU-T H.222.0 v9 (08/2023) / ISO/IEC 13818-1 §2.4.3.2 (PES payload
//!   start, no pointer_field), §2.4.3.3 (continuity_counter, duplicate and
//!   gap handling), §2.4.3.6 (PES packet), §2.4.3.7 (semantics, `PES_packet_length`
//!   0, Table 2-21 optional fields, PES extension, P-STD buffer, trick
//!   modes), `stream_id` assignments.
//! - ETSI TS 101 154 V2.10.1 §4.1.8: AVS3 `stream_id_extension` carriage.
//! - T/AI 109.7-2024 clause 8.1.2: AVS3 `stream_id_extension` values.
#![no_std]
#![cfg_attr(docsrs, feature(doc_cfg))]
#![deny(missing_docs)]

extern crate alloc;

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

mod assembler;
mod error;
mod packet;
mod stream_id;
mod timestamp;

pub use assembler::PesAssembler;
pub use error::{Error, Result};
pub use packet::{
    AdditionalCopyInfo, ESCR_FIELD_LEN, EsRate, Escr, FREEZE_FRAME_RESERVED_VALUE, PStdBuffer,
    PesExtension, PesExtensionField, PesHeader, PesLength, PesPacket, ProgramPacketSequenceCounter,
    ScramblingControl, TrickMode, Truncation,
};
pub use stream_id::{STREAM_ID_EXTENSION_AVS3_AUDIO, STREAM_ID_EXTENSION_AVS3_VIDEO, StreamId};
pub use timestamp::{Dts, Pts};

/// The 3-byte `packet_start_code_prefix` that opens every PES packet (`0x000001`).
pub const PACKET_START_CODE_PREFIX: [u8; 3] = [0x00, 0x00, 0x01];
