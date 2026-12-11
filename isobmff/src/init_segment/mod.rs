//! Typed init-segment (moov) box tree — ISO/IEC 14496-12:2026 §8.2–8.7.
//!
//! Complete typed representation of the `moov` hierarchy found in ISOBMFF
//! initialisation segments. Container sizes are **computed** from children
//! (no `self.raw` passthrough). Unknown/opaque child boxes are preserved as
//! [`OpaqueBox`] for byte-exact round-trip.
//!
//! Reuses `TimeToSampleBox`, `CompositionOffsetBox`, `EditListBox` from
//! the `timing` module and `AVCSampleEntry` etc. from
//! `sample_entries`.

use crate::box_types::{
    BOX_HEADER_MIN_SIZE, BOX_TYPE_OFFSET, BOX_TYPE_SIZE, BoxIter, FULLBOX_EXTRA_SIZE,
    FULLBOX_FLAGS_MASK, FULLBOX_VERSION_OFFSET, parse_box, write_full_box_header,
};
use crate::error::{Error, Result};
use alloc::boxed::Box;
use alloc::vec;
use alloc::vec::Vec;
use broadcast_core::error::BufferTooShort;
use broadcast_core::ids::TrackId;
use broadcast_core::len::{need_in, need_out};
use broadcast_core::timescale::Timescale;
use broadcast_core::wire::Reader;
use broadcast_core::{Parse, ParseWith, Serialize};

use crate::box_support::{
    ChildOrder, FLAT_TABLE_COUNT_OFFSET, FLAT_TABLE_FLAGS_OFFSET, FLAT_TABLE_HEADER_LEN,
    FLAT_TABLE_VERSION_OFFSET, FULLBOX_FLAGS_WIDTH, FULLBOX_FLAGS_WIRE_OFFSET, FULLBOX_VERSION_LEN,
    OpaqueBox, SerializeBox, bounded_entry_count, check_entry_count, flat_table_len,
    parse_flat_table, serialize_container, serialize_flat_table,
};
use crate::limits::Limits;
use crate::quicktime::QuickTimeSound;

/// Wire width of one transformation-matrix value.
const MATRIX_VALUE_LEN: usize = core::mem::size_of::<i32>();
/// Number of values in a transformation matrix.
const MATRIX_VALUES: usize = 9;
/// Wire length of a transformation matrix.
const MATRIX_WIRE_LEN: usize = MATRIX_VALUES * MATRIX_VALUE_LEN;

/// Reserved bytes in the fixed part of an audio sample entry.
pub const AUDIO_SAMPLE_ENTRY_RESERVED_LEN: usize = 6;

mod containers;
mod header_boxes;
mod movie;
mod sample_entries;
mod sample_tables;
mod support;

pub use containers::*;
pub use header_boxes::*;
pub use movie::*;
pub use sample_entries::*;
pub use sample_tables::*;

#[cfg(test)]
mod tests;
