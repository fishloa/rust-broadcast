//! Error type for RIST RTCP message parsing/serialization.
//!
//! Field-by-field semantics are documented in the curated spec oracle,
//! `private/specs-verified/vsf/rist-runtime/tr-06-1-simple-profile.md` (VSF TR-06-1:2020).

/// Result alias for `rist-runtime` parsing/serialization.
pub type Result<T> = core::result::Result<T, Error>;

/// A RIST RTCP message parse / serialize error.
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

    /// The RTCP version field was not 2 (RFC 3550 §6.4.1).
    #[error(transparent)]
    UnsupportedVersion(#[from] broadcast_core::error::UnsupportedVersion),

    /// The RIST APP name field was not `0x52495354` ("RIST").
    #[error("invalid RIST APP name: expected 0x52495354, got 0x{0:08X}")]
    InvalidAppName(u32),

    /// The APP subtype field did not match an expected value.
    #[error("invalid subtype: {0}")]
    InvalidSubtype(u8),

    /// The FMT field in an RTPFB packet did not match the expected value.
    #[error("invalid FMT: expected {expected}, got {got}")]
    #[non_exhaustive]
    InvalidFmt {
        /// The expected FMT value.
        expected: u8,
        /// The actual FMT value.
        got: u8,
    },

    /// The RTCP packet type did not match the expected value.
    #[error("invalid packet type: expected {expected}, got {got}")]
    #[non_exhaustive]
    InvalidPacketType {
        /// The expected PT value.
        expected: u8,
        /// The actual PT value.
        got: u8,
    },

    /// A Range NACK contained more than 16 range entries per the spec limit.
    #[error("too many range requests: max {max}, got {got}")]
    #[non_exhaustive]
    TooManyRanges {
        /// Maximum allowed.
        max: usize,
        /// Actual count.
        got: usize,
    },

    /// The padding field was not a multiple of 4 bytes.
    #[error("padding length {0} is not a multiple of 4")]
    InvalidPaddingLength(usize),

    /// The RTCP padding bit (P, RFC 3550 §6.4.1) was set but the last byte
    /// of the sub-packet names an impossible padding length: 0 (a set P bit
    /// MUST carry at least one padding byte) or more bytes than the sub-packet
    /// body contains (an over-run claim would read past the packet).
    #[error("invalid padding count {count}: body is {body} byte(s)")]
    #[non_exhaustive]
    InvalidPaddingCount {
        /// The padding-count byte (last byte of the padded sub-packet).
        count: usize,
        /// Bytes in the sub-packet body (everything after the common header).
        body: usize,
    },

    /// The padding (P) bit was set on a packet whose layout fixes `P = 0`
    /// (the RTT Echo, TR-06-1:2020 §5.2.6: its padding is an in-message field
    /// of its own, not RFC 3550 §6.4.1 padding).
    #[error("padding bit set on a packet that requires P = 0")]
    PaddingBitSet,

    /// A RIST compound packet's SDES sub-packet had no CNAME item
    /// (TR-06-1:2020 §5.2.1 requires SDES(CNAME) in every compound packet).
    #[error("RIST compound SDES packet is missing a CNAME item")]
    MissingCname,

    /// A RIST compound packet contained more than one RTT Echo sub-packet
    /// (TR-06-1:2020 §5.2.6 permits at most one per compound packet).
    #[error("duplicate RTT Echo in RIST compound packet")]
    DuplicateRttEcho,

    /// A sub-packet inside a RIST compound packet had a packet type not
    /// valid at that position (TR-06-1:2020 §5.2.1 compound structure).
    #[error("unexpected packet type inside RIST compound: {0}")]
    UnexpectedPacketType(u8),

    /// An error from the underlying `rtp_packet::rtcp` module.
    #[error(transparent)]
    Rtcp(rtp_packet::rtcp::Error),

    /// A length or count did not fit the wire field it is written to
    /// (#1129): a serializer that narrowed a `usize` with `as u16` (or
    /// similar) would have silently wrapped and emitted a misframed packet;
    /// this is returned instead.
    #[error(transparent)]
    FieldOverflow(#[from] broadcast_core::error::FieldOverflow),

    /// A field held a value its position does not allow (a tunnel message's
    /// text, a PSK packet without its Key or Sequence Number).
    #[error(transparent)]
    InvalidField(#[from] broadcast_core::error::InvalidField),

    /// A PSK tunnel's sequence number wrapped and no fresh nonce could be
    /// drawn (VSF TR-06-2:2024 §7.2: a new nonce "at least every time the
    /// sequence counter … wraps to zero"). Nothing is sent, keep-alives
    /// included, until a nonce is drawn: every send tries again, and so
    /// does `Tunnel::rekey`.
    #[error("the PSK sequence number wrapped and no fresh nonce could be drawn (TR-06-2 §7.2)")]
    RekeyRequired,

    /// A fixed-size message was followed by bytes it does not define.
    #[error(transparent)]
    LengthMismatch(#[from] broadcast_core::error::LengthMismatch),
}

impl Error {
    /// Builds [`Self::InvalidPaddingCount`].
    #[must_use]
    pub fn invalid_padding_count(count: usize, body: usize) -> Self {
        Self::InvalidPaddingCount { count, body }
    }
}

impl From<rtp_packet::rtcp::PaddingCountError> for Error {
    fn from(e: rtp_packet::rtcp::PaddingCountError) -> Self {
        Error::InvalidPaddingCount {
            count: e.count,
            body: e.body,
        }
    }
}

impl From<rtp_packet::rtcp::Error> for Error {
    fn from(e: rtp_packet::rtcp::Error) -> Self {
        use rtp_packet::rtcp::Error as Rtcp;
        match e {
            Rtcp::InvalidValue(v) if v.field == "rtcp_version" => Error::UnsupportedVersion(
                broadcast_core::error::UnsupportedVersion::new("RTCP", u32::from(v.value as u8)),
            ),
            Rtcp::BufferTooShort(b) => Error::BufferTooShort(b),
            Rtcp::OutputBufferTooSmall(o) => Error::OutputBufferTooSmall(o),
            Rtcp::InvalidValue(v) if v.field == "rtcp_compound" => {
                Error::UnexpectedPacketType(v.value as u8)
            }
            Rtcp::InvalidPaddingCount(p) => p.into(),
            Rtcp::InvalidFmt { expected, got, .. } => Error::InvalidFmt { expected, got },
            Rtcp::InvalidPacketType { expected, got, .. } => {
                Error::InvalidPacketType { expected, got }
            }
            other => Error::Rtcp(other),
        }
    }
}
