//! EBML (RFC 8794) and Matroska/WebM (RFC 9559) for the rust-broadcast
//! workspace: the element syntax, a sans-IO reader that walks a file one
//! Cluster header and one Block at a time, and a sans-IO writer that emits a
//! file as Blocks arrive. Every element (the EBML header, `Void`, `CRC-32`,
//! `Segment`, `SeekHead`, `Info`, `Tracks`, `Cluster`, `Cues`, `Chapters`,
//! `Tags`, `Attachments`) and the `SimpleBlock`/`Block` header with all four
//! lacing forms is typed, and every typed element round-trips byte for byte:
//! the encoded width of each size and integer is kept, field order is the
//! file's, and an element the crate does not name stays [`ebml::Unknown`]
//! with its id and payload.
//!
//! The crate sits below [`transmux`](https://docs.rs/transmux), whose
//! `MatroskaDemux` and `MkvMuxStage` are the reader's and writer's first
//! consumers; it knows element syntax only, never a media IR or a codec
//! bitstream, and depends only on [`broadcast_core`], `thiserror` and
//! `bytes`. It is `no_std` + `alloc` without the `std` feature, which adds
//! the blocking [`driver`]. Every count, depth or size read from a file is
//! checked against the caller's [`Limits`] before anything is allocated.
//! The reader is permissive by default ([`reader::Mode`]): what it skips is
//! reported as a [`reader::Warning`], and unknown-size `Segment`/`Cluster`
//! boundaries are found by sibling id.
//!
//! # Reference pages
//!
//! - [`pages::coverage`]: coverage by module
//! - [`pages::standards`]: broadcast-matroska docs
//! - [`pages::testing`]: how the crate is tested
//!
//! # Quickstart
//!
//! Walk a WebM file with the blocking driver, list its tracks and read every
//! frame:
//!
//! ```
//! use std::fs::File;
//!
//! use broadcast_matroska::driver::{DriverStep, FileReader};
//! use broadcast_matroska::reader::Mode;
//! use broadcast_matroska::Limits;
//!
//! let limits = Limits::for_profile(broadcast_core::Profile::Server).with_max_cues(1_000_000);
//! let file = File::open("../fixtures/mkv/vp9-opus.webm")?;
//! let mut driver = FileReader::new(file, Mode::Strict, limits)?;
//!
//! let mut codecs = Vec::new();
//! let mut frame = Vec::new();
//! let mut frames = 0;
//! loop {
//!     match driver.step()? {
//!         DriverStep::Tracks { tracks, .. } => {
//!             codecs.extend(tracks.iter().map(|track| track.codec_id().to_owned()));
//!         }
//!         DriverStep::Block(block) => {
//!             driver.read_frame(&block, &mut frame)?;
//!             frames += 1;
//!         }
//!         DriverStep::Done => break,
//!         _ => {}
//!     }
//! }
//! assert_eq!(codecs, ["V_VP9", "A_OPUS"]);
//! assert!(frames > 0);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # How do I...
//!
//! - Read a file's tracks and every frame over a seekable source:
//!   [`driver::FileReader`], [`driver::DriverStep`],
//!   `examples/list_samples.rs`.
//! - Read only the `Info` and `Tracks` and parse the typed `Tracks` element:
//!   [`driver::FileReader`], [`matroska::Tracks`],
//!   `examples/list_tracks.rs`.
//! - Seek to a timestamp through the Cues or the Cluster index:
//!   [`driver::FileReader::seek_to`], [`reader::SeekOutcome`],
//!   `examples/seek.rs`.
//! - Read from a pipe or socket that cannot seek back:
//!   [`driver::ForwardReader`]; no example yet.
//! - Drive the reader yourself without blocking I/O: [`reader::Reader`],
//!   [`reader::Step`], [`reader::Reader::supply`]; no example yet.
//! - Remux or write a Matroska/WebM file: [`writer::Writer`],
//!   [`writer::Layout`], [`writer::info_element`],
//!   [`writer::tracks_element`], [`writer::Write`], `examples/remux.rs`.
//! - Walk the raw EBML element tree: [`ElementHeader`], [`matroska::ids`],
//!   `examples/dump_elements.rs`.
//! - Read the EBML header's `DocType`: [`ebml::EbmlHeader`],
//!   `examples/dump_elements.rs`.
//! - Parse a `SimpleBlock`/`Block` and split its lace: [`matroska::Block`],
//!   [`matroska::BlockHeader`], [`matroska::Lacing`]; no example yet.
//! - Read or write one scalar element payload (integer, float, string,
//!   date): [`ebml::scalar`]; no example yet.
//! - Set the hostile-input caps a file is read under: [`Limits::for_profile`]
//!   and its `with_*` setters, every example.
//!
//! # Modules
//!
//! - [`ebml`]: RFC 8794 element framing: [`ElementId`], [`VintSize`]
//!   (including the unknown size, with its encoded width), [`ElementHeader`],
//!   the size-driven [`ebml::ElementIter`] walker, the scalar payload codecs,
//!   the EBML header, and the global `Void` and `CRC-32` elements.
//! - [`matroska`]: RFC 9559 elements: [`ids`](matroska::ids) (every element
//!   id, its type and its parent), the typed element model rooted at
//!   [`matroska::Segment`], the `SimpleBlock`/`Block` header with all four
//!   lacing forms, and the tag-statistics and value types.
//! - [`reader`]: the sans-IO reader (`Step::Need` and `supply`), Cues-driven
//!   seeking, the permissive and unknown-size rules, and per-track codec
//!   delay, seek pre-roll and encryption facts on [`reader::TrackInfo`].
//! - [`writer`]: the sans-IO writer: header, tracks, Clusters as Blocks
//!   arrive, Cues and the `Info.Duration` patch, returned as
//!   [`writer::Write`] values.
//! - [`driver`] (feature `std`): blocking [`driver::FileReader`] and
//!   [`driver::ForwardReader`] that answer the reader's demands themselves.
//! - [`limits`]: the hostile-input caps.
//! - [`error`]: the crate's [`Error`].
//!
//! # Feature flags
//!
//! - `std` (default): the blocking [`driver`] module; without it the crate
//!   is `no_std` + `alloc`.
//! - `serde`: `serde::Serialize` on the element types.
//!
//! # Spec citations
//!
//! - **EBML**: RFC 8794 (`private/specs-verified/ietf/specs/rfc8794_ebml.txt`),
//!   §4 (VINT), §5 (Element ID), §6 (Element Data Size), §7 (element types),
//!   §8 (document structure), §11.2 (the EBML header's elements), §11.3
//!   (global elements).
//! - **Matroska**: RFC 9559 (`private/specs-verified/ietf/specs/rfc9559_matroska.txt`),
//!   §5 (element definitions), §6 (Segment), §11 (timestamps), §12 (Block
//!   structure), and §27.1 (the element-ID registry). The demux-relevant
//!   subset is transcribed at
//!   `private/specs-verified/mpeg/transmux/webm/ebml-matroska.md`.

#![cfg_attr(not(any(feature = "std", test)), no_std)]
#![forbid(unsafe_code)]
#![cfg_attr(docsrs, feature(doc_cfg))]
#![deny(missing_docs)]
extern crate alloc;

#[cfg(feature = "std")]
pub mod driver;
pub mod ebml;
pub mod error;
pub mod limits;
pub mod matroska;
pub mod reader;
pub mod writer;

pub use ebml::{ElementHeader, ElementId, VintSize};
pub use error::{Error, Result};
pub use limits::Limits;
pub use matroska::Element;

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

#[cfg(doc)]
/// Reference pages of this crate, the same files as `docs/` in the repository.
pub mod pages {
    #[doc = include_str!("../docs/rustdoc-links.md")]
    #[doc = include_str!("../docs/COVERAGE.md")]
    pub mod coverage {}
    #[doc = include_str!("../docs/rustdoc-links.md")]
    #[doc = include_str!("../docs/README.md")]
    pub mod standards {}
    #[doc = include_str!("../docs/rustdoc-links.md")]
    #[doc = include_str!("../docs/TESTING.md")]
    pub mod testing {}
}
