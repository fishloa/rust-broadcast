//! RIST Simple Profile (VSF TR-06-1:2020): the RTCP messages that make
//! retransmission work, and a sans-IO ARQ engine that decides when to ask for
//! a lost packet and which buffered packets to resend. The wire codecs are the
//! Range NACK and RTT Echo (both carried in RTCP APP packets named `RIST`) and
//! the sender and receiver compound packets of §5.2.1; the RFC 4585 bitmask
//! NACK and the RTCP packets themselves come from `rtp-packet`'s `rtcp` module,
//! which this crate builds on. Every wire type round-trips byte for byte.
//!
//! Nothing here opens a socket or reads a clock: [`arq::Receiver`] and
//! [`arq::Sender`] take the caller's `now` as a `Duration`, and the caller
//! moves the bytes, typically over its own UDP sockets with `rtp-packet` for
//! the media packets.
//!
//! The Main Profile (VSF TR-06-2:2024) is the [`tunnel`] module: the GRE
//! tunnel with its keep-alive, Reduced Overhead and full-datagram packets, a
//! sans-IO [`tunnel::endpoint::Tunnel`], and Pre-Shared Key encryption behind
//! the `psk` feature. Bonding (TR-06-1 §5.4) needs no separate buffer: feed the
//! packets of every connection of a stream to one [`arq::Receiver`]. DTLS, EAP-SRP and null-packet deletion
//! are out of scope.
//!
//! # Quickstart
//!
//! A loopback of the whole recovery path: a sender buffers four packets, the
//! receiver misses two, asks for them with a Range NACK, and the sender
//! answers.
//!
//! ```rust
//! use broadcast_core::{Parse, Serialize};
//! use core::time::Duration;
//! use rist_runtime::arq::{ArqConfig, Receiver, Sender};
//! use rist_runtime::RangeNack;
//!
//! let ms = Duration::from_millis;
//!
//! // Sender side: remember what was sent (packet count cap, not time).
//! let mut tx = Sender::new(64, ms(20));
//! for seq in 100u16..=103 {
//!     tx.on_sent(seq, u32::from(seq) * 90, &[seq as u8; 4]);
//! }
//!
//! // Receiver side: 101 and 102 never arrive.
//! let mut rx = Receiver::new(ArqConfig::appendix_b_defaults());
//! rx.feed(100, ms(0));
//! rx.feed(103, ms(1));
//!
//! // After the 70 ms reorder section the gap is a confirmed loss.
//! let mut due = Vec::new();
//! let mut now = 80;
//! while due.is_empty() && now < 2_000 {
//!     due = rx.tick(ms(now)).due;
//!     now += 10;
//! }
//! assert_eq!(due.len(), 1);
//! assert_eq!((due[0].start, due[0].additional), (101, 1));
//!
//! // Put the request on the wire and parse it back at the sender.
//! let nack = RangeNack { ssrc_media: 0x1234_5678, ranges: due, padding: vec![] };
//! let wire = nack.try_to_bytes().unwrap();
//! let received = RangeNack::parse(&wire).unwrap();
//!
//! let resent = tx.on_range_nack(&received, ms(now));
//! let seqs: Vec<u16> = resent.iter().map(|r| r.seq).collect();
//! assert_eq!(seqs, [101, 102]);
//! ```
//!
//! # How do I...
//!
//! - Detect losses and resend them: [`arq::Receiver`], [`arq::Sender`],
//!   [`RangeNack`], `examples/arq_recovery.rs`.
//! - Ask with the RFC 4585 bitmask form instead of ranges:
//!   [`arq::seqs_to_fci`], `rtp_packet::rtcp::GenericNack`,
//!   `examples/build_generic_nack.rs`.
//! - Measure the round-trip time: [`RttEcho`], [`RttEchoKind`],
//!   `examples/build_rtt_echo.rs`.
//! - Build or check a compound RTCP packet: [`RistReceiverCompound`],
//!   [`RistSenderCompound`]; no example yet.
//! - Run a Main Profile tunnel: [`tunnel::endpoint::Tunnel`],
//!   `examples/main_profile_tunnel.rs`.
//! - Read or write a tunnel packet: [`tunnel::GrePacket`],
//!   [`tunnel::TunnelPayload`].
//! - Merge redundant or load-shared paths: feed every connection into one
//!   [`arq::Receiver`] with [`arq::Receiver::feed_rtp`].
//!
//! # Modules
//!
//! - [`nack`]: the Range NACK and its packet ranges.
//! - [`rtt_echo`]: RTT Echo request and response.
//! - [`compound`]: the sender and receiver compound packets.
//! - [`arq`]: the receiver and sender ARQ engines and the RTT estimate.
//! - [`tunnel`]: the Main Profile tunnel, PSK and endpoint.
//! - [`error`]: the codec error type.
//!
//! # Feature flags
//!
//! - `std` (default): the standard library; without it the crate is `no_std`,
//!   needing only `alloc`.
//! - `psk`: TR-06-2 §7 Pre-Shared Key encryption (`tunnel::psk`).
//!
//! # Spec citations
//!
//! VSF TR-06-1:2020 §5.2.1 (compound structure), §5.2.6 (RTT Echo), §5.3.2.1
//! (bitmask NACK), §5.3.2.2 (range NACK), §5.3.3 (retransmitted packets),
//! §5.3.4 (burst control), §5.4 (bonding); VSF TR-06-2:2024 §5.1 to §5.6,
//! §7, Annex B; RFC 4585 §6.1 and §6.2.1; RFC 3550 §6.4.1 (padding);
//! RFC 8086, RFC 2784, RFC 2890 (GRE); RFC 8018 §5.2; RFC 3686 §2.1.
#![cfg_attr(not(feature = "std"), no_std)]
#![cfg_attr(docsrs, feature(doc_cfg))]
#![deny(missing_docs)]

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

extern crate alloc;

pub mod arq;
pub mod compound;
pub mod error;
pub mod nack;
pub mod rtt_echo;
pub mod tunnel;

// ---------------------------------------------------------------------------
// Named constants — VSF TR-06-1:2020 + RFC 4585
// ---------------------------------------------------------------------------

/// RIST APP name — ASCII `"RIST"` (TR-06-1 §5.2.6, §5.3.2.2).
pub const RIST_APP_NAME: [u8; 4] = [0x52, 0x49, 0x53, 0x54];

/// RIST APP name as a `u32` for fast comparison (`0x52495354`).
pub const RIST_APP_NAME_U32: u32 = 0x5249_5354;

/// RTT Echo Request subtype (TR-06-1 §5.2.6).
pub const SUBTYPE_RTT_ECHO_REQUEST: u8 = 2;

/// RTT Echo Response subtype (TR-06-1 §5.2.6).
pub const SUBTYPE_RTT_ECHO_RESPONSE: u8 = 3;

/// Range NACK subtype (TR-06-1 §5.3.2.2).
pub const SUBTYPE_RANGE_NACK: u8 = 0;

pub(crate) use rtp_packet::rtcp::{FMT_GENERIC_NACK, PT_APP, PT_RTPFB, RTCP_HEADER_LEN, WORD_LEN};

// ---------------------------------------------------------------------------
// Re-exports for convenience
// ---------------------------------------------------------------------------

pub use compound::{ReportPart, RistReceiverCompound, RistSenderCompound};
pub use error::{Error, Result};
pub use nack::{PacketRange, RangeNack};
pub use rtt_echo::{RttEcho, RttEchoKind};
