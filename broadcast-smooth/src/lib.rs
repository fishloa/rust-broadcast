//! Microsoft Smooth Streaming (MS-SSTR) client Manifest syntax: the
//! `SmoothStreamingMedia` document a Smooth server serves at `/Manifest`,
//! parsed into a typed model ([`SmoothManifest`], [`StreamIndex`],
//! [`QualityLevel`], the [`C`] fragment timeline, [`Protection`]) and
//! rendered back with [`SmoothManifest::to_xml`]. Every element and attribute
//! of the client manifest (MS-SSTR §2.2.2) is covered, including the live and
//! DVR attributes, `CustomAttributes`, the typed `FourCC`, and the
//! fragment-URL template of §2.2.2.4 with its `{bitrate}` and `{start time}`
//! tokens.
//!
//! The crate sits below the container hub: `smooth-runtime`'s pull client,
//! `multimux`'s origin and `transmux`'s `SmoothPackager` all read or write
//! manifests through it, while `transmux` keeps the fragments and the
//! codec-configuration glue. It depends on `broadcast-core` and on
//! `broadcast-common`'s bounded XML reader (shared with `broadcast-dash`) and
//! is `std` only. Every bound on a hostile manifest is the caller's
//! [`SmoothLimits`]. The writer builds the document from the model alone, so
//! a manifest re-parses to the same model, not to the same bytes.
//!
//! # Quickstart
//!
//! Build a two-fragment video manifest, render it, parse it back and resolve
//! each fragment's URL:
//!
//! ```
//! use broadcast_common::xml_chars::XmlLimits;
//! use broadcast_smooth::{C, QualityLevel, SmoothLimits, SmoothManifest, StreamIndex, StreamType};
//!
//! let limits = SmoothLimits::for_profile(broadcast_core::Profile::Server)
//!     .with_xml(XmlLimits::for_profile(broadcast_core::Profile::Server)
//!         .with_max_bytes(4 << 20)
//!         .with_max_depth(32)
//!         .with_max_elements(100_000)
//!         .with_max_attribute_bytes(2 * 65_536)
//!         .with_max_attributes(256))
//!     .with_max_chunk_run(100_000)
//!     .with_max_codec_private_data_hex_len(65_536);
//!
//! let quality = QualityLevel::new("H264", 1_500_000, vec![0x00, 0x00, 0x00, 0x01, 0x67])
//!     .with_size(1280, 720);
//! let manifest = SmoothManifest::new(vec![
//!     StreamIndex::new(
//!         StreamType::Video,
//!         "QualityLevels({bitrate})/Fragments(video={start time})",
//!         vec![quality],
//!     )
//!     .with_counts(2, 1)
//!     .with_chunks(vec![C::new(20_000_000).at(0), C::new(20_000_000)]),
//! ])
//! .with_duration(40_000_000);
//!
//! let xml = manifest.to_xml()?;
//! let max_chunk_run = limits.max_chunk_run;
//! let parsed = SmoothManifest::parse(&xml, limits)?;
//! assert_eq!(parsed, manifest);
//!
//! let video = &parsed.streams[0];
//! let urls: Vec<String> = video
//!     .enumerate_chunks(max_chunk_run)?
//!     .into_iter()
//!     .map(|(start, _duration)| video.resolve_fragment_url(&video.qualities[0], start))
//!     .collect();
//! assert_eq!(
//!     urls,
//!     [
//!         "QualityLevels(1500000)/Fragments(video=0)",
//!         "QualityLevels(1500000)/Fragments(video=20000000)",
//!     ]
//! );
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # How do I...
//!
//! - Parse a client manifest and list its streams and quality levels:
//!   [`SmoothManifest::parse`], [`SmoothLimits`],
//!   `examples/parse_manifest.rs`.
//! - Expand a stream's `c` timeline into fragment start times and
//!   durations: [`StreamIndex::enumerate_chunks`],
//!   `examples/parse_manifest.rs`.
//! - Build a live/DVR manifest with a `Protection` header:
//!   [`SmoothManifest::new`], [`SmoothManifest::live`],
//!   [`SmoothManifest::with_protection`], [`C`], `examples/build_manifest.rs`.
//! - Resolve a fragment URL: [`StreamIndex::resolve_fragment_url`],
//!   [`expand_fragment_url`]; the Quickstart above.
//! - Build or validate a fragment-URL template and name a stream the way
//!   the origins do: [`FragmentUrlPattern`], [`stream_name`]; no example yet.
//! - Recognise a quality level's codec: [`FourCc`]; no example yet.
//! - Decode `CodecPrivateData` within a bound: [`hex_decode`]; no example
//!   yet.
//!
//! # Choosing limits
//!
//! No limit struct here has a `Default`. Each one offers
//! `for_profile(broadcast_core::Profile)`, a complete preset whose every
//! number is a documented constant, and a typed `with_*` setter per field:
//!
//! | Profile | Sized for |
//! |---|---|
//! | `Embedded` | one program, a few hundred MB of memory, 32-bit or wasm32, few elementary streams (values checked against the 256 MiB budget where exercised, #4834) |
//! | `Device` | single-service playback on a phone, tablet, TV or desktop, about 30 s of read-ahead |
//! | `Server` | a live origin or HLS server carrying several programs |
//! | `Headend` | a whole multiplex with full SI/EPG, up to 2048 PIDs |
//!
//! The presets: `manifest::SmoothLimits`.
//!
//! # Modules
//!
//! The crate has no public modules: every item is exported at the root. By
//! area:
//!
//! - The manifest model: [`SmoothManifest`], [`StreamIndex`], [`StreamType`],
//!   [`QualityLevel`], [`C`], [`Protection`], [`CustomAttribute`],
//!   [`FourCc`], and the version and timescale constants.
//! - Parsing and writing: [`SmoothLimits`], [`SmoothParseError`],
//!   [`ManifestWriteError`], [`hex_decode`].
//! - Fragment URLs: [`FragmentUrlPattern`], [`expand_fragment_url`],
//!   [`stream_name`], [`UrlPatternError`], [`TOKEN_BITRATE`],
//!   [`TOKEN_START_TIME`].
//!
//! # Feature flags
//!
//! - `std` (default): links `std` and `broadcast-common`'s XML reader; the
//!   crate is `std` only.
//! - `manifest` (default): implies `std`; the client manifest surface is
//!   always compiled, so this only selects those dependencies.
//!
//! # Spec citations
//!
//! MS-SSTR §2.2.2 (client Manifest: `SmoothStreamingMedia`, `StreamIndex`,
//! `QualityLevel`, the `c` timeline, `Protection`), §2.2.2.4 (`UrlPattern`),
//! §2.2.2.5 (`FourCC`), §2.2.3 (`FragmentRequest`); transcribed at
//! `private/specs-verified/mpeg/transmux/smooth/ms-sstr.md`.
#![cfg_attr(docsrs, feature(doc_cfg))]
#![deny(missing_docs)]

extern crate alloc;

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

mod fourcc;
mod manifest;
mod url_pattern;

pub use fourcc::FourCc;

pub use manifest::{
    C, CustomAttribute, DEFAULT_MAJOR_VERSION, DEFAULT_MINOR_VERSION, ExtraAttribute,
    ManifestWriteError, Protection, ProtectionHeader, QualityLevel, SMOOTH_DEFAULT_TIMESCALE,
    SMOOTH_TIMESCALE, SmoothLimits, SmoothManifest, SmoothParseError, StreamIndex, StreamType,
    TOKEN_BITRATE, TOKEN_START_TIME, hex_decode,
};
pub use url_pattern::{
    FIRST_STREAM_ORDINAL, FragmentUrlPattern, UrlPatternError, expand_fragment_url, stream_name,
};
