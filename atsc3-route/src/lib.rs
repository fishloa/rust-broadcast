//! ATSC 3.0 ROUTE binary framing (ATSC A/331 Annex A): the ROUTE-specific
//! delta on top of the LCT/ALC/FLUTE wire formats of `rmt-flute`. A
//! [`RoutePacket`] is an LCT header constrained to ROUTE's mandated field
//! widths and PSI rule, a 32-bit FEC Payload ID decoded by the SPI bit
//! ([`SourceFecPayloadId`] for source flows, [`RepairFecPayloadId`] for repair
//! flows), and the opaque delivery-object payload; [`Codepoint`] gives the Table
//! A.3.6 semantics.
//!
//! It builds on `broadcast-core` and `rmt-flute` and is `no_std` + `alloc`.
//! ATSC 3.0 work in this workspace is archived: the crate is maintained but not
//! extended. It does not parse signalling documents (S-TSID, USBD, MPD, FDT
//! Instance XML), does not implement RaptorQ, and only carries the HET
//! constants of `EXT_ROUTE_PRESENTATION_TIME` and `EXT_TOL`, not decoders for
//! their bodies (no real capture carries them).
//!
//! # Quickstart
//!
//! Build a source-flow ROUTE packet, serialize it, and parse it back:
//!
//! ```rust
//! use atsc3_route::{Codepoint, RouteFecPayloadId, RoutePacket, SourceFecPayloadId};
//! use broadcast_core::{Parse, Serialize};
//!
//! let cci = [0u8; 4];
//! let lct = rmt_flute::LctHeader {
//!     reserved: 0,
//!     version: rmt_flute::LCT_VERSION,
//!     psi: rmt_flute::PSI_SPI,
//!     close_session: false,
//!     close_object: false,
//!     codepoint: 128,
//!     cci: &cci,
//!     tsi: rmt_flute::Tsi::new(3000, 4)?,
//!     toi: rmt_flute::Toi::new(6034, 4)?,
//!     extensions: vec![],
//! };
//! let payload = [0xDEu8, 0xAD, 0xBE, 0xEF];
//! let packet = RoutePacket {
//!     lct,
//!     fec_payload_id: RouteFecPayloadId::Source(SourceFecPayloadId { start_offset: 1408 }),
//!     payload: &payload,
//! };
//!
//! let bytes = packet.try_to_bytes()?;
//! let parsed = RoutePacket::parse(&bytes)?;
//! assert_eq!(parsed, packet);
//! assert!(parsed.spi());
//! assert!(matches!(parsed.codepoint(), Codepoint::Indirect(128)));
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # How do I...
//!
//! - Parse a ROUTE packet from a capture: [`RoutePacket`] through
//!   `broadcast_core::Parse`, `examples/parse_route_fdt.rs`.
//! - Build and serialize a media-fragment packet: [`RoutePacket`],
//!   [`SourceFecPayloadId`], `examples/build_route_media_fragment.rs`.
//! - Decide between source and repair flow and decode the FEC Payload ID:
//!   [`RouteFecPayloadId::parse`], `examples/fec_payload_ids.rs`.
//! - Read what a Codepoint means: [`Codepoint::known_semantics`],
//!   `examples/codepoints.rs`.
//! - Recognise the ROUTE extension types in an LCT extension chain:
//!   [`HET_EXT_ROUTE_PRESENTATION_TIME`], [`HET_EXT_TOL_24`], [`HET_EXT_TOL_48`],
//!   no example yet.
//!
//! # Modules
//!
//! - [`mod@codepoint`]: [`Codepoint`], [`FormatId`], [`FragMode`] and
//!   [`CodepointSemantics`] (Table A.3.6 and Table A.3.2).
//! - [`mod@ext`]: the extension header type constants.
//! - [`mod@fec`]: [`SourceFecPayloadId`], [`RepairFecPayloadId`] and the
//!   SPI-dispatched [`RouteFecPayloadId`].
//!
//! [`RoutePacket`] and its width constants ([`ROUTE_VERSION`], [`ROUTE_CCI_LEN`],
//! [`ROUTE_TSI_LEN`], [`ROUTE_TOI_LEN`], [`ROUTE_PSI_SOURCE`]) and the
//! [`Error`] type are defined in private modules and re-exported at the root.
//!
//! # Feature flags
//!
//! - `std` (default): links the standard library and enables `std` in
//!   `rmt-flute`; off gives `no_std` + `alloc`.
//! - `serde`: serialize-only `serde::Serialize` on the public types (and
//!   `rmt-flute/serde`).
//!
//! # Spec citations
//!
//! ATSC A/331 Annex A: §A.3.4 and §A.3.6 (constrained LCT fields), §A.3.5.1 and
//! §A.3.5.2 (source and repair FEC Payload IDs), Table A.3.6 (Codepoint
//! semantics), Table A.3.2 (format IDs), §A.3.7.1 and §A.3.8.1 (extension HET
//! constants); RFC 5651, RFC 5775 and RFC 6726 through `rmt-flute`; RFC 6330
//! §3.2 (SBN/ESI field widths only). Transcription:
//! `private/specs-verified/atsc/atsc3/a331-route.md`.
#![no_std]
#![cfg_attr(docsrs, feature(doc_cfg))]
#![deny(missing_docs)]

extern crate alloc;

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

pub mod codepoint;
mod error;
pub mod ext;
pub mod fec;
mod packet;

pub use codepoint::{Codepoint, CodepointSemantics, FormatId, FragMode};
pub use error::{Error, Result};
pub use ext::{HET_EXT_ROUTE_PRESENTATION_TIME, HET_EXT_TOL_24, HET_EXT_TOL_48};
pub use fec::{
    MAX_ESI, ROUTE_FEC_PAYLOAD_ID_LEN, RepairFecPayloadId, RouteFecPayloadId, SourceFecPayloadId,
};
pub use packet::{
    ROUTE_CCI_LEN, ROUTE_PSI_SOURCE, ROUTE_TOI_LEN, ROUTE_TSI_LEN, ROUTE_VERSION, RoutePacket,
};
