#![no_std]
#![deny(missing_docs)]

//! Deprecated: `rtcp-packet` moved to `rtp-packet` as [`rtp_packet::rtcp`](https://docs.rs/rtp-packet/latest/rtp_packet/rtcp/).
//!
//! This crate no longer contains code. It exists only so crates.io can carry a
//! final deprecation notice; parse RTCP packets with `rtp-packet` instead.
//!
//! ```ignore
//! // Before (rtcp-packet 0.5):
//! use rtcp_packet::{CommonHeader, RtcpPacket};
//! let packet = RtcpPacket::parse(bytes)?;
//!
//! // After (rtp-packet):
//! use rtp_packet::rtcp::{CommonHeader, RtcpPacket};
//! let packet = RtcpPacket::parse(bytes)?;
//! ```
