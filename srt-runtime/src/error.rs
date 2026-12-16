//! Error type for SRT packet parsing and serialization.
//!
//! Spec grounding: `draft-sharabayko-srt-01` §3 (Packet Structure).

/// Result alias for SRT packet parsing/serialization.
pub type Result<T> = core::result::Result<T, Error>;

/// An SRT packet parse / serialize error.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// Input shorter than required.
    #[error(transparent)]
    BufferTooShort(#[from] broadcast_core::error::BufferTooShort),
    /// The output buffer passed to `serialize_into` was too small.
    #[error(transparent)]
    OutputBufferTooSmall(#[from] broadcast_core::error::OutputBufferTooSmall),
    /// A field value did not fit in its wire bit-width.
    #[error(transparent)]
    FieldOverflow(#[from] broadcast_core::error::FieldOverflow),
    /// The Control Information Field length did not match any known ACK
    /// variant (Full / Small / Light — `draft-sharabayko-srt-01` §3.2.4).
    #[error("ACK CIF length {len} does not match Full (28), Small (16), or Light (4)")]
    #[non_exhaustive]
    InvalidAckLength {
        /// The CIF length actually found, in bytes.
        len: usize,
    },
    /// A NAK loss-list (`draft-sharabayko-srt-01` Appendix A) was not a whole
    /// number of 4-byte entries, or a range entry's second word had its top
    /// bit set (which would make it a nested range).
    #[error("invalid NAK loss list: {reason}")]
    #[non_exhaustive]
    InvalidLossList {
        /// Why the loss list is invalid.
        reason: &'static str,
    },
    /// A Handshake Extension block's declared length (in 4-byte units)
    /// overran the remaining CIF bytes (`draft-sharabayko-srt-01` §3.2.1).
    #[error("handshake extension length {declared} * 4 bytes overruns {remaining} remaining")]
    #[non_exhaustive]
    ExtensionOverrun {
        /// The declared `Extension Length` (in 4-byte blocks).
        declared: u16,
        /// The bytes actually remaining in the CIF.
        remaining: usize,
    },
    /// The Stream ID extension contents were not valid UTF-8 after undoing the
    /// 32-bit little-endian word storage (`draft-sharabayko-srt-01` §3.2.1.3).
    #[error("invalid Stream ID extension UTF-8")]
    InvalidStreamIdUtf8,
    /// A Key Material message (`draft-sharabayko-srt-01` §3.2.2) fixed-value
    /// field did not carry its mandated value.
    #[error("invalid key material {field}: {reason}")]
    #[non_exhaustive]
    InvalidKeyMaterial {
        /// The offending field.
        field: &'static str,
        /// Why it is invalid.
        reason: &'static str,
    },
    /// A type-specific `parse` was called on bytes whose `F` bit (or Control
    /// Type) indicated the other packet kind.
    #[error("wrong packet kind: expected {expected}")]
    #[non_exhaustive]
    WrongPacketKind {
        /// What the caller expected to parse.
        expected: &'static str,
    },
    /// A field documented as reserved / must-be-zero (`draft-sharabayko-srt-01`
    /// §3.2, e.g. `Subtype` on a defined control type, or the header
    /// `Type-specific Information` word where the packet type does not use
    /// it) carried a non-zero value.
    #[error(transparent)]
    ReservedBits(#[from] broadcast_core::error::ReservedBits),
    /// A general structural constraint (not a bit-width overflow) was
    /// violated — e.g. a length that must be a whole number of 4-byte words.
    #[error(transparent)]
    InvalidField(#[from] broadcast_core::error::InvalidField),
    /// A Control Information Field documented as absent (Keep-Alive,
    /// Congestion Warning, Shutdown, ACKACK, Peer Error — §3.2) carried extra
    /// bytes.
    #[error("{what} has {extra} unexpected trailing byte(s)")]
    #[non_exhaustive]
    UnexpectedTrailingBytes {
        /// What was being parsed.
        what: &'static str,
        /// How many bytes were left over.
        extra: usize,
    },
    /// The handshake state machine (`crate::caller`/`crate::listener`) was
    /// fed a control packet that is not a Handshake packet
    /// (`draft-sharabayko-srt-01` §3.2.1) — only Handshake packets
    /// participate in the exchange modeled there.
    #[error("expected a Handshake control packet, got {actual}")]
    #[non_exhaustive]
    UnexpectedControlPacket {
        /// The `Control Type` label of the packet actually fed.
        actual: &'static str,
    },
    /// A handshake state-machine call happened in a state where the draft's
    /// flow (`draft-sharabayko-srt-01` §4.3.1) does not expect it — a driver
    /// bug (e.g. calling `start()` twice, or `feed()` after `Connected`),
    /// not a peer protocol failure.
    #[error("handshake call not valid in state {state}: {reason}")]
    #[non_exhaustive]
    HandshakeOutOfSequence {
        /// The state the handshake was in.
        state: &'static str,
        /// Why the call is not valid there.
        reason: &'static str,
    },
    /// The peer refused the handshake, with the reason it gave
    /// (`draft-sharabayko-srt-01` §4.3, Table 7) — a wrong passphrase
    /// ([`crate::handshake_sm::RejectionReason::BadSecret`]) is distinguishable from a refused
    /// stream or a version mismatch.
    #[error("handshake rejected: {0}")]
    Rejected(crate::handshake_sm::RejectionReason),
    /// The handshake got no (complete) answer within its time or
    /// retransmission budget.
    #[error("handshake timed out ({stage})")]
    #[non_exhaustive]
    HandshakeTimedOut {
        /// Which budget ran out.
        stage: &'static str,
    },
    /// A handshake step failed; `source` is the underlying parse / engine
    /// error and `stage` names where it happened.
    #[error("handshake failed during {stage}: {source}")]
    #[non_exhaustive]
    Handshake {
        /// Where in the handshake the failure happened.
        stage: &'static str,
        /// The underlying error.
        #[source]
        source: alloc::boxed::Box<Error>,
    },
    /// The caller's entropy seed is too short to derive stream keys from.
    #[error("caller entropy seed is {len} bytes, fewer than the required {min}")]
    #[non_exhaustive]
    SeedTooShort {
        /// The seed length the caller supplied.
        len: usize,
        /// The fewest bytes that may be used.
        min: usize,
    },
    /// A caller-supplied configuration value cannot work: refused when the
    /// configuration is built or first used, never repaired.
    #[error("invalid configuration {field}: {rule}")]
    #[non_exhaustive]
    InvalidConfig {
        /// The offending field.
        field: &'static str,
        /// The rule it breaks.
        rule: &'static str,
    },
    /// The caller's [`broadcast_core::damage::DamagePolicy`] refused a
    /// damage report: the connection ends with the same report inside this
    /// error (`crate::io::SrtSocket::recv_event`).
    #[error(transparent)]
    Damage(#[from] broadcast_core::damage::DamageError),
    /// A real-socket I/O failure surfaced by [`crate::io`]'s tokio adapter
    /// (feature `tokio`, which implies `std`). Carries the OS
    /// [`std::io::ErrorKind`] — so e.g. a bind failure (`AddrInUse`) is
    /// distinguishable from a mid-connection reset (`ConnectionReset`) — plus
    /// a fixed `context` naming the failing call site (`"bind"`, `"connect"`,
    /// `"recv"`, `"send"`, …). `std::io::Error` itself is not
    /// `Clone`/`PartialEq`/`Eq` (this enum derives all three), so only its
    /// `kind()` is kept rather than the full error.
    #[cfg(feature = "std")]
    #[error("io error during {context}: {kind:?}")]
    #[non_exhaustive]
    Io {
        /// The `std::io::Error::kind()` of the underlying OS error.
        kind: std::io::ErrorKind,
        /// Which call site failed (e.g. `"bind"`, `"connect"`, `"recv"`,
        /// `"send"`).
        context: &'static str,
    },
}

impl Error {
    /// Builds [`Self::InvalidConfig`].
    #[must_use]
    pub const fn invalid_config(field: &'static str, rule: &'static str) -> Self {
        Self::InvalidConfig { field, rule }
    }
    /// Builds [`Self::HandshakeTimedOut`].
    #[must_use]
    pub fn handshake_timed_out(stage: &'static str) -> Self {
        Self::HandshakeTimedOut { stage }
    }
    /// Builds [`Self::Io`].
    #[cfg(feature = "std")]
    #[must_use]
    pub fn io(kind: std::io::ErrorKind, context: &'static str) -> Self {
        Self::Io { kind, context }
    }
}
