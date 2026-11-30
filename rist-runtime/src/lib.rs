#![doc = include_str!("../README.md")]
#![cfg_attr(not(feature = "std"), no_std)]
#![cfg_attr(docsrs, feature(doc_cfg))]
#![warn(missing_docs)]

extern crate alloc;

pub mod arq;
pub mod compound;
pub mod error;
pub mod nack;
pub mod rtt_echo;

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

/// Read the big-endian 32-bit field at `offset` of `bytes`.
pub(crate) fn be_u32(bytes: &[u8], offset: usize) -> u32 {
    const FIELD_LEN: usize = core::mem::size_of::<u32>();
    let mut field = [0_u8; FIELD_LEN];
    field.copy_from_slice(&bytes[offset..offset + FIELD_LEN]);
    u32::from_be_bytes(field)
}

pub(crate) use rtp_packet::rtcp::{FMT_GENERIC_NACK, PT_APP, PT_RTPFB, RTCP_HEADER_LEN, WORD_LEN};

// ---------------------------------------------------------------------------
// Re-exports for convenience
// ---------------------------------------------------------------------------

pub use compound::{ReportPart, RistReceiverCompound, RistSenderCompound, UnknownPacket};
pub use error::{Error, Result};
pub use nack::{PacketRange, RangeNack};
pub use rtt_echo::{RttEcho, RttEchoKind};
