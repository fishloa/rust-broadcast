//! SMPTE ST 291-1 ancillary (ANC) data packets, parsed and serialised as
//! typed structures for their two transports, MPEG-2 TS and RTP.
//!
//! An ANC packet (SMPTE ST 291-1:2011) is the generic carrier for VANC and
//! HANC payloads such as captions, AFD, timecode and SCTE 104 messages. This
//! crate handles the packet content (`DID`, `SDID`, user data words, the
//! parity rule and `Checksum_Word`) once, in [`AncContent`], and carries it
//! over MPEG-2 TS as SMPTE ST 2038:2021 (an `anc_data_descriptor` in the PMT
//! and an ANC data PES packet, feature `ts`) and over RTP as IETF RFC 8331,
//! the payload format SMPTE ST 2110-40:2023 builds on (feature `rtp`). The
//! payload itself stays opaque: interpreting a `DID`/`SDID` is the caller's
//! job.
//!
//! It builds on `broadcast-core` (traits, bit I/O), `broadcast-common` (the
//! 33-bit clock), `mpeg-pes` (the PES header) and, with `rtp`, `rtp-packet`;
//! `mpeg-ts` supplies the surrounding TS packetisation. Every structure
//! round-trips byte for byte. Parsing is tolerant of bad word parity (the
//! caller opts in to validation) but refuses a `Data_Count` or checksum that
//! disagrees with the words it covers. `no_std` + `alloc`.
//!
//! # Quickstart
//!
//! Build an ST 2038 ANC data PES packet, serialise it and parse it back:
//!
//! ```rust
//! # #[cfg(feature = "ts")]
//! # fn main() {
//! use st291::{AncDataPacket, AncPacket};
//!
//! let pkt = AncDataPacket {
//!     pes_priority: false,
//!     copyright: false,
//!     original_or_copy: false,
//!     pts: 90_000,
//!     anc_packets: vec![AncPacket::build(false, 9, 0, 0x61, 0x01, &[0xCF, 0x01]).unwrap()],
//!     stuffing_bytes: 0,
//! };
//! let mut bytes = vec![0u8; pkt.serialized_len()];
//! pkt.serialize_into(&mut bytes).unwrap();
//! let parsed = AncDataPacket::parse(&bytes).unwrap();
//! assert_eq!(parsed, pkt);
//! assert!(parsed.anc_packets[0].validate().unwrap().checksum);
//! # }
//! # #[cfg(not(feature = "ts"))]
//! # fn main() {}
//! ```
//!
//! # How do I...
//!
//! - Build an ST 2038 ANC data PES packet: [`AncDataPacket`], [`AncPacket`],
//!   `examples/build_anc.rs`.
//! - Parse an ANC data PES packet taken from a TS PID: [`AncDataPacket`],
//!   `examples/parse_anc.rs`.
//! - Check parity, `Data_Count` and checksum of a received packet:
//!   [`AncPacket::validate`], [`ValidationReport`],
//!   `examples/validate_and_signal.rs`.
//! - Announce the ANC stream in a PMT: [`AncDataDescriptor`],
//!   [`ANC_STREAM_TYPE`], [`VANC_FORMAT_IDENTIFIER_BYTES`],
//!   `examples/validate_and_signal.rs`.
//! - Build an ANC-over-RTP payload and its RTP packet: [`AncRtpPayload`],
//!   [`RtpAncPacket`], [`AncContent::build`], `examples/build_anc_rtp.rs`.
//! - Parse an RTP datagram carrying ANC: [`AncRtpPayload::parse_rtp_packet`],
//!   [`ExtendedSequenceNumber::extended`], `examples/parse_anc_rtp.rs`.
//!
//! # Modules
//!
//! The crate has no public modules: the shared content ([`AncContent`],
//! [`ValidationReport`]), the TS transport ([`AncDataPacket`], [`AncPacket`],
//! [`AncDataDescriptor`], [`Descriptor`]), the RTP transport
//! ([`AncRtpPayload`], [`RtpAncPacket`], [`FieldSense`]) and [`Error`] are
//! all at the crate root.
//!
//! # Feature flags
//!
//! - `std` (default): link the standard library; without it the crate is
//!   `no_std` + `alloc`.
//! - `ts` (default): the SMPTE ST 2038:2021 MPEG-2 TS transport.
//! - `rtp`: the RFC 8331 / ST 2110-40 RTP transport; adds `rtp-packet`.
//! - `serde`: `Serialize` on the public types.
//!
//! [`AncContent`] is compiled whatever the features.
//!
//! # Spec citations
//!
//! SMPTE ST 2038:2021 §4.1 Table 1 and §4.2 Table 2; IETF RFC 8331 §2,
//! §2.1, §3.1 and §4; SMPTE ST 291-1:2011 §6.1 to §6.7
//! (`private/specs-verified/smpte/st291/anc_parity_checksum.md`,
//! `private/specs-verified/smpte/st291/anc_packet_291.md`).
#![no_std]
#![cfg_attr(docsrs, feature(doc_cfg))]
#![deny(missing_docs)]

extern crate alloc;

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

#[cfg(feature = "ts")]
mod anc;
mod anc_content;
#[cfg(feature = "ts")]
mod descriptor;
mod error;
#[cfg(feature = "rtp")]
mod rtp;

#[cfg(feature = "ts")]
pub use anc::{
    ANC_PES_HEADER_DATA_LENGTH, ANC_STREAM_ID, AncDataPacket, AncPacket, PACKET_START_CODE_PREFIX,
    STUFFING_BYTE,
};
pub use anc_content::{AncContent, ValidationReport};
#[cfg(feature = "ts")]
pub use descriptor::{
    ANC_DATA_DESCRIPTOR_TAG, ANC_STREAM_TYPE, AncDataDescriptor, Descriptor,
    VANC_FORMAT_IDENTIFIER, VANC_FORMAT_IDENTIFIER_BYTES,
};
pub use error::{Error, Result};
#[cfg(feature = "rtp")]
pub use rtp::{
    ANC_RTP_DEFAULT_CLOCK_RATE, ANC_RTP_MEDIA_TYPE, ANC_RTP_PAYLOAD_HEADER_LEN, AncRtpPayload,
    ExtendedSequenceNumber, FieldSense, RtpAncPacket,
};

/// Bits per byte, for bit<->byte length conversions.
#[cfg(any(feature = "ts", feature = "rtp"))]
pub(crate) const BITS_PER_BYTE: usize = u8::BITS as usize;

/// Byte width of a 16-bit field.
#[cfg(feature = "rtp")]
pub(crate) const U16_LEN: usize = core::mem::size_of::<u16>();

/// Copy `N` big-endian bytes at `offset` into an array.
#[cfg(feature = "rtp")]
pub(crate) fn be<const N: usize>(bytes: &[u8], offset: usize) -> Result<[u8; N]> {
    bytes
        .get(offset..offset + N)
        .and_then(|s| s.first_chunk::<N>())
        .copied()
        .ok_or(Error::BufferTooShort(
            broadcast_core::error::BufferTooShort::new(
                offset + N,
                bytes.len(),
                "fixed-width big-endian field",
            ),
        ))
}
