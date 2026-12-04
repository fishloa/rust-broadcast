//! The binary wire formats of IETF Reliable Multicast Transport (RMT): LCT
//! headers (RFC 5651), ALC packets (RFC 5775), the FLUTE extension headers
//! (RFC 6726) and NORM messages (RFC 5740), used to deliver files and streams
//! over IP multicast. No broadcast-specific standard is implemented here;
//! delivery systems built on RMT (3GPP MBMS download delivery, DVB-MABR, ATSC
//! 3.0 ROUTE through `atsc3-route`) consume the crate rather than own it.
//!
//! It depends only on `broadcast-core` and is `no_std` + `alloc`. It is wire
//! format only: no FEC scheme or symbol coding (a FEC Payload ID is opaque
//! bytes whose size you supply), no FDT Instance XML, no session, congestion
//! control or NORM state machines, and no `EXT_AUTH` verification. Reserved bits
//! the RFCs tell receivers to ignore are preserved so input round-trips
//! byte-exactly.
//!
//! # Quickstart
//!
//! Build an LCT header, serialize it, and parse it back:
//!
//! ```rust
//! use broadcast_core::ParsePrefix;
//! use rmt_flute::{LCT_VERSION, LctHeader, Toi, Tsi};
//!
//! let cci = [0u8; 4];
//! let hdr = LctHeader {
//!     reserved: 0,
//!     version: LCT_VERSION,
//!     psi: 0,
//!     close_session: false,
//!     close_object: false,
//!     codepoint: 0,
//!     cci: &cci,
//!     tsi: Tsi::new(0, 4)?,
//!     toi: Toi::new(0, 0)?,
//!     extensions: vec![],
//! };
//! let mut buf = vec![0u8; hdr.serialized_len()];
//! hdr.serialize_into(&mut buf)?;
//! let (parsed, used) = LctHeader::parse_prefix(&buf)?;
//! assert_eq!(used, buf.len());
//! assert_eq!(parsed, hdr);
//! # Ok::<(), rmt_flute::Error>(())
//! ```
//!
//! # How do I...
//!
//! - Build an LCT or ALC packet with FLUTE's `EXT_FDT`: [`LctHeader`],
//!   [`AlcPacket`], [`ExtFdt`], `examples/build_lct.rs`.
//! - Parse an ALC/FLUTE packet and read its extensions: [`AlcPacket::parse`],
//!   [`ExtFdt::parse`], `examples/parse_flute.rs`.
//! - Read the FEC Payload ID of a packet: [`FecPayloadId`] (opaque) and
//!   [`FecPayloadId128`] (one concrete layout), `examples/parse_flute.rs`.
//! - Compute how an object splits into source blocks: [`SourceBlockPartition`],
//!   `examples/source_blocks.rs`.
//! - Parse or build a NORM message: [`NormCommonHeader`], [`NormData`],
//!   `examples/parse_norm.rs`.
//! - Walk or build a header-extension chain: [`parse_chain`],
//!   [`serialize_chain`], [`HeaderExtension`], no example yet.
//! - Read the sender time extension: [`ExtTime`], no example yet.
//! - Parse NORM commands and feedback: [`NormCmd`], [`NormFeedback`], no example
//!   yet.
//!
//! # Modules
//!
//! The crate has no public modules; everything is re-exported at the root.
//!
//! - LCT and ALC: [`LctHeader`], [`Tsi`], [`Toi`], [`AlcPacket`],
//!   [`FecPayloadId`], [`FecPayloadId128`], [`SourceBlockPartition`].
//! - Header extensions: [`HeaderExtension`], [`parse_chain`],
//!   [`serialize_chain`], [`chain_len`], [`ExtTime`], [`LctExtType`], the `HET_*`
//!   codes.
//! - FLUTE: [`ExtFdt`], [`ExtCenc`], [`CencAlgorithm`], [`TOI_FDT`],
//!   [`FLUTE_VERSION`].
//! - NORM: [`NormCommonHeader`], [`SenderWord`], [`NormInfo`], [`NormData`],
//!   [`NormCmd`], [`NormCmdBody`], [`NormFeedback`], [`NormMessageType`],
//!   [`NormCmdType`], [`NormAckType`] and the `NORM_*` constants.
//! - Errors: [`Error`] and [`Result`].
//!
//! # Feature flags
//!
//! - `std` (default): links the standard library; off gives `no_std` + `alloc`.
//! - `serde`: serialize-only `serde::Serialize` on the public types.
//!
//! # Spec citations
//!
//! RFC 5651 §5 (LCT header, flag-driven CCI/TSI/TOI widths, §5.2 header
//! extensions, EXT_NOP, EXT_AUTH, EXT_TIME); RFC 5775 §3 (ALC packet, EXT_FTI,
//! PSI SPI bit); RFC 6726 (FLUTE: EXT_FDT, EXT_CENC, TOI 0 FDT Instance);
//! RFC 5740 §4 (NORM common header, NORM_INFO, NORM_DATA, NORM_CMD,
//! NORM_NACK/NORM_ACK, header extensions); RFC 5052 §9.1 (Block Partitioning
//! Algorithm; edition not vendored, unverified). Transcriptions live under
//! `private/specs-verified/ietf/`.
#![no_std]
#![cfg_attr(docsrs, feature(doc_cfg))]
#![deny(missing_docs)]

extern crate alloc;

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

mod alc;
mod error;
mod ext;
mod fec;
mod flute;
mod id;
mod lct;
mod lct_ext;
mod norm;

pub use alc::{
    AlcPacket, FEC_PAYLOAD_ID_128_LEN, FecPayloadId128, HET_EXT_FTI as ALC_HET_EXT_FTI, PSI_SPI,
};
pub use error::{Error, Result};
pub use ext::{FIXED_HET_MIN, HeaderExtension, WORD, chain_len, parse_chain, serialize_chain};
pub use fec::SourceBlockPartition;
pub use flute::{
    CencAlgorithm, EXT_CONTENT_LEN, ExtCenc, ExtFdt, FDT_INSTANCE_ID_MAX, FLUTE_VERSION,
    HET_EXT_CENC, HET_EXT_FDT, TOI_FDT,
};
pub use id::{FecPayloadId, ID_MAX_LEN, Toi, Tsi};
pub use lct::{FIXED_HEADER_LEN, LCT_VERSION, LctHeader};
pub use lct_ext::{
    ExtTime, HET_EXT_AUTH as LCT_HET_EXT_AUTH, HET_EXT_NOP, HET_EXT_TIME, LctExtType, USE_ERT,
    USE_SCT_HIGH, USE_SCT_LOW, USE_SLC,
};
pub use norm::{
    COMMON_HEADER_LEN, FEEDBACK_FIXED_LEN, HET_EXT_AUTH as NORM_HET_EXT_AUTH, HET_EXT_CC,
    HET_EXT_FTI as NORM_HET_EXT_FTI, HET_EXT_RATE, NORM_FLAG_EXPLICIT, NORM_FLAG_FILE,
    NORM_FLAG_INFO, NORM_FLAG_REPAIR, NORM_FLAG_STREAM, NORM_FLAG_UNRELIABLE, NORM_INFO_FIXED_LEN,
    NORM_NODE_ANY, NORM_NODE_NONE, NORM_VERSION, NormAckType, NormCmd, NormCmdBody, NormCmdType,
    NormCommonHeader, NormData, NormFeedback, NormInfo, NormMessageType, SENDER_WORD_LEN,
    SUBTYPE_TRAILING_LEN, SenderWord,
};
