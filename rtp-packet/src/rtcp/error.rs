//! Error type for RTCP packet parsing/serialization.
//!
//! Field-by-field semantics are documented in the curated spec oracle,
//! `private/specs-verified/rtp/rtcp-packet/rtcp.md` (RFC 3550 §6).

/// Result alias for `rtp_packet::rtcp` parsing/serialization.
pub type Result<T> = core::result::Result<T, Error>;

/// A padded RTCP packet whose padding count (RFC 3550 §6.4.1) is zero or
/// larger than the packet body.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("invalid padding count {count}: body is {body} byte(s)")]
pub struct PaddingCountError {
    /// The padding-count byte (last byte of the body).
    pub count: usize,
    /// Bytes in the packet body (everything after the common header).
    pub body: usize,
}

/// An RTCP packet parse / serialize error.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// Input (on parse) or output buffer (on serialize) shorter than required.
    #[error(transparent)]
    BufferTooShort(#[from] broadcast_core::error::BufferTooShort),
    /// Output buffer passed to `serialize_into` was smaller than
    /// `serialized_len()`.
    #[error(transparent)]
    OutputBufferTooSmall(#[from] broadcast_core::error::OutputBufferTooSmall),
    /// A field value did not fit its wire bit-width, or the two's-complement
    /// version field was not `2` (RFC 3550 §6.4.1: "The version defined by
    /// this specification is two (2)"), or a derived count (report/source
    /// count, item/reason length) overflowed its field, or SDES/BYE text was
    /// not valid UTF-8 (RFC 3550 §6.5: "encoded according to the UTF-8
    /// encoding").
    #[error(transparent)]
    InvalidValue(#[from] broadcast_core::error::InvalidValue),
    /// A caller-supplied argument violated a documented precondition (e.g. an
    /// empty [`CompoundPacket`](crate::rtcp::CompoundPacket) or one not starting
    /// with SR/RR per RFC 3550 §6.1).
    #[error("invalid input: {0}")]
    InvalidInput(&'static str),
    /// A padded packet's padding count (RFC 3550 §6.4.1) is zero, larger than
    /// the body, or leaves a partial entry behind.
    #[error(transparent)]
    InvalidPaddingCount(#[from] PaddingCountError),
    /// A feedback packet's `FMT` was not the one its type requires.
    #[error("invalid FMT: expected {expected}, got {got}")]
    #[non_exhaustive]
    InvalidFmt {
        /// The `FMT` the packet type requires.
        expected: u8,
        /// The `FMT` found.
        got: u8,
    },
    /// The packet type byte was not the one the type requires.
    #[error("invalid packet type: expected {expected}, got {got}")]
    #[non_exhaustive]
    InvalidPacketType {
        /// The packet type required.
        expected: u8,
        /// The packet type found.
        got: u8,
    },
}

impl Error {
    /// Builds [`Self::InvalidPacketType`].
    #[must_use]
    pub fn invalid_packet_type(expected: u8, got: u8) -> Self {
        Self::InvalidPacketType { expected, got }
    }
}
