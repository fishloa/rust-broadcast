//! SMPTE ST 377-1:2019 Material Exchange Format (MXF): the structure of an
//! MXF file, read and written as typed values.
//!
//! MXF is the file wrapper of broadcast playout servers, archives and
//! camera and editing exports. This crate covers its structure: KLV and BER
//! framing (§6.3, over `broadcast-common`'s `klv`), the Partition Pack
//! (§7.1 to §7.4), the Primer Pack (§9.2), local-set framing (§9.3) with the
//! Table 17 set identification, the Header Metadata Sets an OP1a file
//! carries (Preface, Identification, Content Storage, Essence Container
//! Data, packages, tracks, sequences, source clips, timecode and filler),
//! the Random Index Pack (§12), and the OP1a Operational Pattern label (SMPTE
//! ST 378). Essence stays opaque, Essence Descriptors are identified but not
//! typed, and nothing assembles a whole file.
//!
//! It depends only on `broadcast-core` and `broadcast-common`. Packs and
//! local sets round-trip byte for byte, including the non-minimal BER length
//! widths real encoders write; the typed sets round-trip by value, checked
//! against a real ffmpeg-muxed OP1a file. `no_std` + `alloc`.
//!
//! # Quickstart
//!
//! Build a Header Partition Pack, serialise it and parse it back:
//!
//! ```rust
//! use broadcast_common::klv::BerLength;
//! use broadcast_core::{Parse, Serialize};
//! use st377_1::op1a::{Op1aQualifier, is_op1a, op1a_ul};
//! use st377_1::{PartitionKind, PartitionPack, PartitionStatus};
//!
//! let pack = PartitionPack {
//!     kind: PartitionKind::Header,
//!     status: PartitionStatus::ClosedComplete,
//!     major_version: 1,
//!     minor_version: 3,
//!     kag_size: 512,
//!     this_partition: 0,
//!     previous_partition: 0,
//!     footer_partition: 0,
//!     header_byte_count: 0,
//!     index_byte_count: 0,
//!     index_sid: 0,
//!     body_offset: 0,
//!     body_sid: 0,
//!     operational_pattern: op1a_ul(Op1aQualifier::default()),
//!     essence_containers: Vec::new(),
//!     essence_containers_batch: None,
//!     len_size: BerLength::Minimal,
//! };
//! let bytes = pack.try_to_bytes().unwrap();
//! let parsed = PartitionPack::parse(&bytes).unwrap();
//! assert_eq!(parsed, pack);
//! assert!(is_op1a(&parsed.operational_pattern));
//! ```
//!
//! # How do I...
//!
//! - Walk a file's KLV items and tell packs, sets and essence apart:
//!   [`broadcast_common::klv::collect_klv_items`],
//!   [`PartitionPack::is_partition_key`], [`is_local_set_key`],
//!   [`is_fill_item_key`], `examples/walk_mxf_file.rs`.
//! - Read a Partition Pack and check the file is OP1a: [`PartitionPack`],
//!   [`op1a::is_op1a`], `examples/walk_mxf_file.rs`.
//! - Identify a Header Metadata Set and decode the typed ones:
//!   [`LocalSet::kind`], [`StructuralSetKind`], [`Preface`],
//!   [`MaterialPackage`], `examples/walk_mxf_file.rs`.
//! - Read the Primer Pack's local tags: [`PrimerPack`],
//!   `examples/walk_mxf_file.rs`.
//! - Find every partition from the Random Index Pack: [`RandomIndexPack`],
//!   [`PartitionLocation::byte_offset`], `examples/walk_mxf_file.rs`.
//! - Build a Partition Pack: [`PartitionPack`], [`PartitionKind`],
//!   [`PartitionStatus`], `examples/parse_partition.rs`.
//! - Build a Preface: [`Preface`], [`InterchangeObjectFields`],
//!   [`MxfTimestamp`], `examples/build_preface.rs`.
//! - Build an OP1a label with its qualifier flags: [`op1a::op1a_ul`],
//!   [`op1a::Op1aQualifier`], no example yet.
//!
//! # Modules
//!
//! - [`op1a`]: the SMPTE ST 378 OP1a Operational Pattern label and its
//!   qualifier bits.
//!
//! The packs, local sets, typed Header Metadata Sets, the shared value types
//! ([`UlBytes`], [`Auid`], [`PackageId`], [`StrongRef`], [`Rational`],
//! [`MxfTimestamp`]) and [`Error`] are at the crate root.
//!
//! # Feature flags
//!
//! - `std` (default): link the standard library; without it the crate is
//!   `no_std` + `alloc`.
//! - `serde`: `Serialize` and `Deserialize` on the public types.
//!
//! # Spec citations
//!
//! SMPTE ST 377-1:2019 §6.3, §7.1 to §7.4 (Tables 4 to 8), §9.2, §9.3,
//! Table 17, §12, Annexes A, B and E
//! (`private/specs-verified/smpte/st377-1/st377-1.md`); SMPTE ST 378:2004 for
//! the OP1a label (`private/specs-verified/smpte/st377-1/st378-op1a.md`).
#![cfg_attr(not(feature = "std"), no_std)]
#![cfg_attr(docsrs, feature(doc_cfg))]
#![deny(missing_docs)]

extern crate alloc;

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

mod content_storage;
mod error;
mod essence_container_data;
mod filler_component;
mod identification;
mod klv;
mod local_set;
pub mod op1a;
mod package;
mod partition;
mod preface;
mod primer;
mod random_index_pack;
mod sequence;
mod sets;
mod source_clip;
mod timecode_component;
mod track;
mod types;

pub use content_storage::ContentStorage;
pub use error::{Error, Result};
pub use essence_container_data::EssenceContainerData;
pub use filler_component::FillerComponent;
pub use identification::Identification;
pub use klv::{FILL_ITEM_KEY_PREFIX, FILL_ITEM_KEY_SUFFIX, is_fill_item_key};
pub use local_set::{ItemLengthMode, LocalSet, LocalSetItem, StructuralSetKind, is_local_set_key};
pub use package::{MaterialPackage, SourcePackage};
pub use partition::{PartitionKind, PartitionPack, PartitionStatus};
pub use preface::Preface;
pub use preface::VERSION_1_3;
pub use primer::{LocalTagEntry, PrimerPack};
pub use random_index_pack::{PartitionLocation, RandomIndexPack};
pub use sequence::Sequence;
pub use sets::InterchangeObjectFields;
pub use source_clip::SourceClip;
pub use timecode_component::TimecodeComponent;
pub use track::{EventTrack, StaticTrack, TimelineTrack};
pub use types::{
    Auid, MxfTimestamp, PRODUCT_VERSION_LEN, PackageId, ProductVersion, RATIONAL_LEN, Rational,
    ReleaseType, StrongRef, TIMESTAMP_LEN, UidBatch, UlBytes, decode_utf16_be, encode_utf16_be,
    serialize_uid_batch,
};

// Re-exported so downstream code can build owned local-set item lists for
// dark/private extensions without depending on this crate's internal
// module layout.
pub use sets::LocalSetOwnedItem;
