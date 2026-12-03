//! SCTE-35-specific dispatch traits. `Parse` / `Serialize` come from
//! `broadcast_core` and are imported directly at call sites.
//!
//! These mirror dvb-si's `DescriptorDef` / `TableDef`: each typed wire entity
//! declares its discriminant byte and a SCREAMING_SNAKE diagnostic `NAME`, and
//! the `declare_*!` dispatch macros pin the byte literal in the dispatch list
//! to the trait const via a drift test, so the list can never silently drift
//! from the implemented set.

use broadcast_core::Parse;

/// The supertrait that keeps a dispatch trait closed: only this crate's own
/// types implement it, so a constant or method can be added later without
/// breaking an outside implementor.
pub(crate) mod sealed {
    pub trait Sealed {}
}

/// Implemented by every typed splice command; drives
/// [`crate::commands::AnyCommand`] dispatch. `COMMAND_TYPE` is the
/// `splice_command_type` byte (§9.6.1, Table 7) this type parses.
///
/// Sealed: dispatch plumbing, implemented by this crate's own commands only.
pub trait CommandDef<'a>: Parse<'a, Error = crate::error::Error> + sealed::Sealed {
    /// Wire `splice_command_type` (§9.6.1, Table 7).
    const COMMAND_TYPE: u8;
    /// Diagnostic name, SCREAMING_SNAKE, suffix-free: `SPLICE_INSERT`,
    /// `TIME_SIGNAL`, `BANDWIDTH_RESERVATION`.
    const NAME: &'static str;
}

/// Implemented by every typed splice descriptor; drives
/// [`crate::descriptors::AnySpliceDescriptor`] dispatch. `TAG` is the
/// `splice_descriptor_tag` byte (§10.1, Table 16) this type parses.
///
/// Sealed: dispatch plumbing, implemented by this crate's own descriptors only.
pub trait SpliceDescriptorDef<'a>: Parse<'a, Error = crate::error::Error> + sealed::Sealed {
    /// Wire `splice_descriptor_tag` (§10.1, Table 16).
    const TAG: u8;
    /// The `identifier` for which `TAG` has this meaning (§10.1, Table 16):
    /// a descriptor with the same tag and another identifier is a private one.
    const IDENTIFIER: u32;
    /// Diagnostic name, SCREAMING_SNAKE, suffix-free: `AVAIL`, `DTMF`,
    /// `SEGMENTATION`, `TIME`, `AUDIO`.
    const NAME: &'static str;
}
