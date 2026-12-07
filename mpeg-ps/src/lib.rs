//! MPEG-2 Program Stream framing, per ITU-T H.222.0 v9 (08/2023) / ISO/IEC
//! 13818-1 §2.5: the pack header with its 42-bit SCR, the system header, the
//! Program Stream Map and `MPEG_program_end_code`, with each PES packet handed
//! to `mpeg-pes`. Program Streams are the `.mpg` / `.vob` / DVD container;
//! this crate also reads the de facto DVD-Video `private_stream_1` substream
//! header (AC-3, DTS, LPCM, subpictures).
//!
//! It sits on `mpeg-pes` (PES packets), `mpeg-ts` (the raw descriptor loops
//! of a Program Stream Map), `broadcast-core` and `broadcast-common`, and is
//! used by `container-probe` and by `transmux`'s streaming PS demuxer. Parsed
//! types borrow their input and re-serialize byte-exact; the crate is
//! `no_std` + `alloc` and does no I/O. [`PsScanner`] is sans-IO: fed bytes in
//! any pieces, it holds at most one PES (bounded by the caller's
//! [`PsLimits`]) and resynchronises on the next `pack_start_code` after
//! damage, reporting what it skipped. An MPEG-1 System Stream pack is
//! recognised and refused with [`Error::Mpeg1NotSupported`].
//!
//! # Quickstart
//!
//! Scan a Program Stream fed in pieces: a pack header, one video PES packet
//! and the end code:
//!
//! ```
//! use mpeg_ps::{MAX_PES_BYTES, PsEvent, PsLimits, PsScanner};
//!
//! let stream = [
//!     0x00, 0x00, 0x01, 0xBA, 0x44, 0x00, 0x04, 0x00, 0x04, 0x01, 0x00, 0x00, 0x0F, 0x00,
//!     0x00, 0x00, 0x01, 0xE0, 0x00, 0x0A, 0x80, 0x80, 0x05, 0x21, 0x00, 0x05, 0xBF, 0x21,
//!     0xAA, 0xBB,
//!     0x00, 0x00, 0x01, 0xB9,
//! ];
//!
//! let mut scanner = PsScanner::new(PsLimits::for_profile(broadcast_core::Profile::Server)
//!     .with_max_pes_bytes(MAX_PES_BYTES));
//! let mut seen = Vec::new();
//! for piece in stream.chunks(7) {
//!     scanner.feed(piece);
//!     while let Some(event) = scanner.poll()? {
//!         seen.push(match event {
//!             PsEvent::Pack(header) => format!("pack, mux rate {}", header.program_mux_rate),
//!             PsEvent::Pes { stream_id, packet } => {
//!                 format!("PES {stream_id:#04X}, {} bytes", packet.len())
//!             }
//!             PsEvent::End => "end".to_string(),
//!             other => format!("{other:?}"),
//!         });
//!     }
//! }
//! scanner.finish();
//! while let Some(event) = scanner.poll()? {
//!     seen.push(format!("{event:?}"));
//! }
//! assert_eq!(seen[..3], ["pack, mux rate 3", "PES 0xE0, 16 bytes", "end"]);
//! # Ok::<(), mpeg_ps::Error>(())
//! ```
//!
//! # How do I...
//!
//! - Parse one pack header and read its SCR and mux rate: [`PackHeader`],
//!   `examples/parse_pack_header.rs`.
//! - Stream a large `.mpg` file in bounded memory: [`PsScanner`],
//!   [`PsEvent`], [`PsLimits`], `examples/walk_ps.rs`.
//! - Walk a whole buffer into packs, keeping what parsed past damage:
//!   [`program_stream::scan_packs`], [`program_stream::PackScan`]; no example
//!   yet.
//! - Read the elementary streams a Program Stream Map declares:
//!   [`ProgramStreamMap`], [`EsMapEntry`]; no example yet.
//! - Read the system header's rate and buffer bounds: [`SystemHeader`],
//!   [`StdBufferBound`]; no example yet.
//! - Split a DVD `private_stream_1` payload into its substream header and
//!   audio: [`PrivateStream1Header::split`], [`SubstreamId`]; no example yet.
//!
//! # Modules
//!
//! - [`scan`]: the sans-IO [`PsScanner`] and its events and limits.
//! - [`program_stream`]: the whole-buffer pack walker ([`program_stream::Pack`],
//!   [`program_stream::scan_packs`]).
//! - [`program_stream_map`]: the Program Stream Map and its entries.
//! - [`private_stream`]: the DVD-Video `private_stream_1` substream header and
//!   LPCM parameters.
//!
//! The pack header ([`PackHeader`], [`Scr`]) and system header
//! ([`SystemHeader`]) are exported at the root.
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
//! - `serde`: `serde::Serialize` on the public types.
//!
//! # Spec citations
//!
//! - ITU-T H.222.0 v9 (08/2023) / ISO/IEC 13818-1 §2.5.3 (pack and system
//!   header, Tables 2-37 to 2-40), §2.5.4 (Program Stream Map, Table 2-41);
//!   PES through `mpeg-pes` (§2.4.3.6).
//! - DVD-Video `private_stream_1` substream header: de facto, recorded in
//!   `private/specs-verified/mpeg/mpeg-ps/private-stream-1-substream-defacto.md`.
#![no_std]
#![cfg_attr(docsrs, feature(doc_cfg))]
#![deny(missing_docs)]

extern crate alloc;

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

mod error;
mod pack_header;
pub mod private_stream;
pub mod program_stream;
pub mod program_stream_map;
#[doc = "Sans-IO pack/PES scanner."]
pub mod scan;
mod scr;
mod system_header;

/// Bytes before a program-stream packet body: the 4-byte start code
/// (`packet_start_code_prefix` + `stream_id`) and the 16-bit length field.
pub(crate) const PREFIX_LEN: usize = core::mem::size_of::<u32>() + core::mem::size_of::<u16>();

pub use error::{Error, Result};
pub use pack_header::PackHeader;
pub use private_stream::{PrivateStream1Header, SubstreamId};
pub use program_stream_map::{EsMapEntry, ProgramStreamMap};
pub use scan::{MAX_PES_BYTES, PsEvent, PsLimits, PsScanner};
pub use scr::Scr;
pub use system_header::{StdBufferBound, SystemHeader};

/// The 3-byte `packet_start_code_prefix` that opens PES and PSM packets
/// (`0x000001`) — the one definition lives in `mpeg-pes` (#1141).
use mpeg_pes::PACKET_START_CODE_PREFIX;

/// `MPEG_program_end_code` — `0x000001B9`, terminates the program stream.
pub const PROGRAM_END_CODE: u32 = 0x0000_01B9;
