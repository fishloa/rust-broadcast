//! SCTE 104 dispatch traits, mirroring scte35-splice's `CommandDef`.
//!
//! Each typed operation implements `OperationDef`, supplying its `op_id`
//! discriminant and diagnostic `NAME`. The `declare_operations!` macro in
//! `any.rs` pins the byte literal to this trait const via a drift test.

use broadcast_core::Parse;

/// The supertrait that keeps a dispatch trait closed: only this crate's own
/// types implement it, so a constant or method can be added later without
/// breaking an outside implementor.
pub(crate) mod sealed {
    pub trait Sealed {}
}

/// Implemented by every typed SCTE 104 operation; drives
/// [`crate::operations::AnyOperation`] dispatch.
///
/// Sealed: dispatch plumbing, implemented by this crate's own operations only.
pub trait OperationDef<'a>: Parse<'a, Error = crate::error::Error> + sealed::Sealed {
    /// Wire `opID` (Tables 8-3/8-4).
    const OP_ID: u16;
    /// Diagnostic name, SCREAMING_SNAKE: `SPLICE_REQUEST`, `TIME_SIGNAL_REQUEST`, …
    const NAME: &'static str;
}
