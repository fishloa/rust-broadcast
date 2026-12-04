//! ULE, Unidirectional Lightweight Encapsulation (RFC 4326) with extension
//! formats (RFC 5163): IP and other network-layer datagrams carried over
//! MPEG-2 Transport Streams on DVB-S, -T and -C links. The crate parses and
//! builds the SubNetwork Data Unit (SNDU), models its extension-header chain,
//! and reassembles SNDUs that span TS packets.
//!
//! It sits on `mpeg-ts` (TS framing and duplicate-packet handling),
//! `broadcast-common` and `broadcast-core`, and is `no_std` + `alloc`. It is a
//! framing library: the PDU is returned opaque, the bodies of Mandatory
//! extension headers stay opaque, and you pick the ULE PID and hand over TS
//! payloads yourself. A wrong `Length` or CRC-32 on the wire is a parse error;
//! both are recomputed on serialize, never passed through.
//!
//! # Quickstart
//!
//! Build an SNDU from typed fields, serialize it, and parse it back (the parse
//! re-checks the CRC-32):
//!
//! ```rust
//! use ule::{Sndu, TypeField, ETHERTYPE_IPV4};
//!
//! let pdu = [0x45u8, 0x00, 0x00, 0x14]; // start of an IPv4 header
//! let sndu = Sndu::new(
//!     TypeField::EtherType(ETHERTYPE_IPV4),
//!     Some([0x00, 0x01, 0x02, 0x03, 0x04, 0x05]),
//!     &pdu,
//! );
//! let mut wire = vec![0u8; sndu.serialized_len()];
//! let written = sndu.serialize_into(&mut wire)?;
//! assert_eq!(Sndu::parse(&wire[..written])?, sndu);
//! # Ok::<(), ule::Error>(())
//! ```
//!
//! # How do I...
//!
//! - Build and serialize an SNDU: [`Sndu::new`], [`Sndu::serialize_into`],
//!   `examples/build_sndu.rs`.
//! - Parse an SNDU and check its CRC-32: [`Sndu::parse`],
//!   `examples/receive_sndu.rs`.
//! - Reassemble SNDUs from TS packet payloads: [`UleReceiver::push`],
//!   `examples/receive_sndu.rs`.
//! - Reassemble from whole TS packets and discard a legal duplicate:
//!   [`UleReceiver::push_with_continuity`], `examples/receive_ts_packets.rs`.
//! - Carry an extension header: [`PayloadChain`], [`ExtensionHeader`],
//!   `examples/extension_chain.rs`.
//! - Tell an EtherType from a Next-Header Type field: [`TypeField`],
//!   `examples/build_sndu.rs`.
//! - Spot the End Indicator or padding in a TS payload: [`is_end_indicator`],
//!   no example yet.
//!
//! # Modules
//!
//! The crate has no public modules; everything is re-exported at the root.
//!
//! - SNDU framing: [`Sndu`], [`TypeField`], [`is_end_indicator`] and the
//!   header-length and indicator constants ([`BASE_HEADER_LEN`], [`NPA_LEN`],
//!   [`CRC_LEN`], [`END_INDICATOR`], [`END_INDICATOR_LENGTH`], [`PADDING_BYTE`],
//!   [`ETHERTYPE_BOUNDARY`], [`ETHERTYPE_IPV4`], [`ETHERTYPE_IPV6`]).
//! - Extension headers: [`ExtensionHeader`], [`PayloadChain`],
//!   [`MandatoryHType`], [`OptionalHType`] and the `H_TYPE_*` codes.
//! - TS receive path: [`UleReceiver`] and [`TS_PAYLOAD_LEN`].
//! - Errors: [`Error`] and [`Result`].
//!
//! # Feature flags
//!
//! - `std` (default): links the standard library; off gives `no_std` + `alloc`.
//! - `serde`: serialize-only `serde::Serialize` on the public types.
//!
//! # Spec citations
//!
//! RFC 4326 §4 (SNDU format, §4.4 Type field split at `0x0600`, §4.6 CRC-32),
//! §5 (extension-header framing, §5.1 Test-SNDU, §5.2 Bridged-Frame, §5.3
//! Extension-Padding), §6 and §7 (TS encapsulation and receiver); RFC 5163 §3.1
//! (TS-Concat), §3.2 (PDU-Concat), §3.3 (TimeStamp). Transcriptions:
//! `private/specs-verified/ietf/specs/rfc4326_ule.txt` and
//! `private/specs-verified/ietf/specs/rfc5163_ule_ext.txt`.
#![no_std]
#![cfg_attr(docsrs, feature(doc_cfg))]
#![deny(missing_docs)]

extern crate alloc;

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

mod error;
mod ext_header;
mod sndu;
mod ts;
mod type_field;

pub use error::{Error, Result};
pub use ext_header::{
    ExtensionHeader, H_TYPE_BRIDGED_FRAME, H_TYPE_EXT_PADDING, H_TYPE_PDU_CONCAT, H_TYPE_TEST_SNDU,
    H_TYPE_TIMESTAMP, H_TYPE_TS_CONCAT, MandatoryHType, OptionalHType, PayloadChain,
};
pub use sndu::{
    BASE_HEADER_LEN, CRC_LEN, END_INDICATOR, END_INDICATOR_LENGTH, NPA_LEN, PADDING_BYTE, Sndu,
    is_end_indicator,
};
pub use ts::{TS_PAYLOAD_LEN, UleReceiver};
pub use type_field::{ETHERTYPE_BOUNDARY, ETHERTYPE_IPV4, ETHERTYPE_IPV6, TypeField};
