//! RTP and RTCP wire formats (RFC 3550): the RTP fixed header, CSRC list,
//! padding and generic header extension (§5.1, §5.3.1), the RTCP Sender and
//! Receiver Reports, SDES, BYE, APP and compound packets (§6), RFC 4585
//! Generic NACK and Picture Loss Indication (and the keyframe request policy
//! built on it, [`keyframe_request`]), and optionally the RFC 8285 one-byte and two-byte extension
//! elements. Every structure parses and serializes byte for byte. Beside the
//! headers it holds the RTP payload formats as bytes in and bytes out (H.264
//! per RFC 6184, H.265 per RFC 7798, AAC per RFC 3640, KLV per RFC 6597, MPEG-2 TS per RFC 2250,
//! SMPTE ST 2110-20 video and ST 2110-30 audio, and AV3A audio), the RFC 3550 Appendix A.1 sequence validity check, and a
//! reorder buffer.
//!
//! This is the one RTP codec of the workspace: `transmux`, `rtsp-runtime`'s
//! users, `broadcast-client`, `dvb-stream`, `webrtc-runtime`, `rist-runtime`
//! and `st291` share it. It is `no_std` + `alloc`, opens no socket and keeps
//! no clock; every policy (how long to wait for a missing packet, how many to
//! hold, when to send a report) is the caller's. Reassembly reports each
//! access unit it discards for a lost or unsupported packet as damage rather
//! than delivering it broken.
//!
//! # Quickstart
//!
//! Parse a real packet (produced by `transmux`'s RTP packetiser over the
//! committed `h264-aac.ts` capture), write it back byte for byte, and build
//! one from fields:
//!
//! ```rust
//! # #[cfg(feature = "std")]
//! # fn main() {
//! use broadcast_core::{Parse, Serialize};
//! use rtp_packet::{RtpPacket, SeqNo, Ssrc};
//! use broadcast_common::bounded::{Limit, read_file_bounded};
//! use std::path::Path;
//!
//! // One datagram: a file larger than an Ethernet MTU is not a packet.
//! const ONE_PACKET: Limit = Limit::new("RTP packet file", 1500);
//!
//! let wire = read_file_bounded(Path::new("../fixtures/rtp/rtp-simple.bin"), ONE_PACKET).unwrap();
//! let pkt = RtpPacket::parse(&wire).unwrap();
//! assert!(pkt.extension.is_none() && pkt.csrc.is_empty());
//! println!("pt={} seq={} ts={} ssrc={}",
//!     pkt.payload_type, pkt.sequence_number.get(), pkt.timestamp, pkt.ssrc);
//! assert_eq!(pkt.try_to_bytes().unwrap(), wire);
//!
//! // Build one from fields.
//! let out = RtpPacket {
//!     marker: true,
//!     payload_type: 96,
//!     sequence_number: SeqNo::new(1),
//!     timestamp: 3600,
//!     ssrc: Ssrc::new(0x1234_5678),
//!     csrc: vec![],
//!     extension: None,
//!     padding: None,
//!     payload: &[0xDE, 0xAD, 0xBE, 0xEF],
//! };
//! let bytes = out.try_to_bytes().unwrap();
//! assert_eq!(RtpPacket::parse(&bytes).unwrap(), out);
//! # }
//! # #[cfg(not(feature = "std"))]
//! # fn main() {}
//! ```
//!
//! # How do I...
//!
//! - Parse an RTP packet and write it back: [`RtpPacket`],
//!   `examples/parse_packet.rs`.
//! - Build an RTP packet from fields: [`RtpPacket`], [`HeaderExtension`],
//!   `examples/build_packet.rs`.
//! - Read and write RFC 8285 extension elements:
//!   [`rfc8285::parse_extensions`] (feature `rfc8285`),
//!   `examples/rfc8285_extensions.rs`.
//! - Build an RTCP Sender Report: [`rtcp::SenderReport`],
//!   [`rtcp::ReportBlock`], `examples/build_sender_report.rs`.
//! - Build and parse a compound RTCP packet: [`rtcp::CompoundPacket`],
//!   [`rtcp::RtcpPacket`], `examples/parse_compound_packet.rs`.
//! - Packetise H.264 with STAP-A and FU-A and reassemble it:
//!   [`payload::h264::stap_a`], [`payload::h264::fu_a`],
//!   [`payload::h264::reassemble`], `examples/h264_fu_a.rs`.
//! - Packetise H.265 with AP and FU and reassemble it:
//!   [`payload::h265::ap`], [`payload::h265::fu`],
//!   [`payload::h265::reassemble`], `examples/h265_fu.rs`.
//! - Follow one source and ignore a stray one: [`SourceSelector`].
//! - Put packets back in order and skip a hole: [`ReorderBuffer`],
//!   [`SeqValidity`], `examples/reorder_and_nack.rs`.
//! - Ask for a retransmission: [`rtcp::GenericNack`], [`rtcp::NackFci`],
//!   `examples/reorder_and_nack.rs`.
//! - Carry MPEG-2 TS over RTP: [`payload::mp2t::Packetiser`],
//!   [`payload::mp2t::ts_payload`], `examples/ts_over_rtp.rs`.
//! - Carry AAC or KLV: [`payload::aac`], [`payload::klv`]; no example yet.
//! - Carry SMPTE ST 2110 video or PCM audio: [`payload::st2110_20`]
//!   ([`packetise`](payload::st2110_20::packetise),
//!   [`depacketise`](payload::st2110_20::depacketise),
//!   [`VideoFmtp`](payload::st2110_20::fmtp::VideoFmtp)) and
//!   [`payload::st2110_30`]; no example yet.
//! - Carry AV3A audio: [`payload::av3a`] (feature `av3a`); no example yet.
//!
//! # Modules
//!
//! RTP: the crate root ([`RtpPacket`], [`HeaderExtension`], the identifier
//! types), [`rfc8285`] (feature `rfc8285`, extension elements), [`seq`]
//! (Appendix A.1 sequence validity), [`reorder`] (the reorder buffer), [`source`]
//! (which SSRC a stream follows, with a new one on probation).
//!
//! RTCP: [`rtcp`] (reports, SDES, BYE, APP, feedback and compound packets,
//! with its own error type).
//!
//! Payload formats: [`payload`] (H.264, H.265, AAC, KLV, MPEG-2 TS, ST 2110-20,
//! ST 2110-30 and, with `av3a`, AV3A).
//!
//! # Feature flags
//!
//! - `std` (default): the standard library; without it the crate is `no_std`,
//!   needing only `alloc`.
//! - `serde`: `serde::Serialize` on the public types.
//! - `rfc8285`: the [`rfc8285`] module.
//! - `av3a`: [`payload::av3a`], the AATF frame codec and its SDP parameters.
//!
//! # Spec citations
//!
//! RFC 3550 §5.1, §5.3.1, §6 and Appendix A.1
//! (`private/specs-verified/ietf/specs/rfc3550_rtp.txt`, transcribed in
//! `private/specs-verified/rtp/rtp-packet/rtp-header.md` and
//! `private/specs-verified/rtp/rtcp-packet/rtcp.md`); RFC 8285 §4.2 and §4.3
//! (`private/specs-verified/rtp/rtp-packet/rfc8285_header_ext.md`); RFC 4585
//! §6.2.1 and §6.3.1 (`private/specs-verified/ietf/specs/rfc4585_rtcp_feedback.txt`); RFC 5506; RFC 6184; RFC 7798; RFC 3640; RFC 6597; RFC 2250 §2; SMPTE ST
//! 2110-20:2022 and RFC 4175; SMPTE ST 2110-30:2025, RFC 3190 and RFC 3551; T/AI
//! 109.7-2024 clause 10.1 and T/AI 109.3-2023 Annex A for AV3A.
#![cfg_attr(not(feature = "std"), no_std)]
#![cfg_attr(docsrs, feature(doc_cfg))]
#![deny(missing_docs)]

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

extern crate alloc;

mod error;
mod header;
mod ids;
pub mod ingest;
pub mod keyframe_request;
pub mod payload;
pub mod reorder;
#[cfg(feature = "rfc8285")]
pub mod rfc8285;
pub mod rtcp;
pub mod seq;
pub mod source;

pub use error::{Error, Result};
pub use header::{
    FIXED_HEADER_LEN, HeaderExtension, MAX_CSRC_COUNT, MAX_PADDING_COUNT, MAX_PAYLOAD_TYPE,
    RTP_VERSION, RtpPacket,
};
pub use ids::{ExtendedSeqNo, SeqNo, Ssrc};
pub use keyframe_request::{
    KeyframeEvent, KeyframeRequest, KeyframeRequester, RequestPolicy, RequestReason,
};
pub use ingest::{Ingest, IngestDamage, IngestLimits, IngestRun, IngestStats, PushOut};
pub use reorder::{ReorderBuffer, Skipped};
pub use seq::{
    MAX_DROPOUT, MAX_MISORDER, MAX_WILD_JUMP_U16, MIN_SEQUENTIAL, RTP_SEQ_MOD,
    RTP_SEQ_MOD_PLUS_ONE, SeqValidity, SeqVerdict,
};
pub use source::{Admission, Discarded, Finish, SourceLimits, SourceSelector, Takeover, Verdict};
