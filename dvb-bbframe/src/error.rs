//! Error type for BBFrame parsing and serialization.

/// Crate-wide result alias.
pub type Result<T> = core::result::Result<T, Error>;

/// Error type for BBFrame parsing and serialization.
///
/// All variants carry spec-clause references in their display messages.
#[derive(Debug, thiserror::Error, PartialEq, Eq, Clone)]
#[non_exhaustive]
pub enum Error {
    /// Input buffer was shorter than the smallest valid encoding.
    #[error(transparent)]
    BufferTooShort(#[from] broadcast_core::error::BufferTooShort),

    /// MODE field is neither 0 (NM) nor 1 (HEM).
    #[error("invalid MODE: {mode} (must be 0 or 1 per EN 302 755 §5.1.7)")]
    #[non_exhaustive]
    InvalidMode {
        /// MODE value that was rejected.
        mode: u8,
    },

    /// TS/GS input stream type is not supported.
    #[error("unsupported TS/GS: 0x{ts_gs:02X}")]
    #[non_exhaustive]
    UnsupportedTsGs {
        /// The invalid TS/GS value.
        ts_gs: u8,
    },

    /// Write buffer passed to `serialize_into` was smaller than `serialized_len()`.
    #[error(transparent)]
    OutputBufferTooSmall(#[from] broadcast_core::error::OutputBufferTooSmall),

    /// A Normal-Mode per-UP stride shorter than one 188-byte user packet.
    #[error("invalid NM stride {stride}: must be 0 or at least {min} bytes (EN 302 755 §5.1.8)")]
    #[non_exhaustive]
    InvalidStride {
        /// The rejected stride.
        stride: usize,
        /// Minimum accepted non-zero stride.
        min: usize,
    },

    /// ISSY form/prefix bit does not match the decoder called.
    #[error("invalid ISSY form: {reason} (EN 302 755 Annex C)")]
    #[non_exhaustive]
    InvalidIssyForm {
        /// Why the form was rejected.
        reason: &'static str,
    },

    /// DFL field is outside the valid range. The enforced ceiling `DFL_MAX_BITS`
    /// (64800) is the DVB-S2 normal-FECFRAME data-field bound (EN 302 307-1
    /// §5.1.4); DVB-T2 is tighter still (0..=53760, EN 302 755 Table 2).
    #[error(
        "DFL={dfl} bits exceeds maximum {max} bits (EN 302 307-1 §5.1.4 S2 normal frame; \
         DVB-T2 tighter per EN 302 755 Table 2)"
    )]
    #[non_exhaustive]
    DflOutOfRange {
        /// DFL value that was rejected.
        dfl: u16,
        /// Maximum allowed DFL.
        max: u16,
    },

    /// A field that the declared [`crate::header::Mode`] does not carry on the
    /// wire (NM-only `upl`/`sync`, or HEM-only `issy_in_header`) was non-default,
    /// so `serialize_into` would silently drop it (EN 302 755 §5.1.7 Table 1).
    #[error("BBHEADER field inconsistent with mode {mode}: {reason}")]
    #[non_exhaustive]
    InconsistentBbheaderMode {
        /// The declared mode.
        mode: crate::header::Mode,
        /// Which field was inconsistent and why.
        reason: &'static str,
    },
}

impl Error {
    /// Builds [`Self::DflOutOfRange`].
    #[must_use]
    pub fn dfl_out_of_range(dfl: u16, max: u16) -> Self {
        Self::DflOutOfRange { dfl, max }
    }

    /// Builds [`Self::UnsupportedTsGs`].
    #[must_use]
    pub fn unsupported_ts_gs(ts_gs: u8) -> Self {
        Self::UnsupportedTsGs { ts_gs }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::format;

    #[test]
    fn buffer_too_short_message_contains_values() {
        let err = Error::BufferTooShort(broadcast_core::error::BufferTooShort {
            need: 10,
            have: 5,
            what: "BBHEADER",
        });
        let msg = format!("{err}");
        assert!(msg.contains("10") && msg.contains("5") && msg.contains("BBHEADER"));
    }

    #[test]
    fn invalid_mode_message_contains_clause_ref() {
        let err = Error::InvalidMode { mode: 3 };
        let msg = format!("{err}");
        assert!(msg.contains("5.1.7"));
    }
}
