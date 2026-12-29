//! W3C TTML2 and IMSC 1.1 timed-text subtitles: a typed document model with
//! a parser and serialiser, a resolver that flattens a document into timed
//! paragraphs, and an IMSC profile validator.
//!
//! It implements W3C TTML2 (Recommendation, 8 November 2018) and checks a
//! documented subset of W3C IMSC 1.1 (Recommendation, 8 November 2018,
//! edited 27 April 2020) Text and Image Profile constraints, with IMSC 1.0.1
//! as a selectable version. TTML is the subtitle format of IMSC, EBU-TT-D and
//! DASH/CMAF text tracks. Parsing and validation are separate passes, so a
//! non-conformant document can still be inspected; unmodelled elements and
//! foreign attributes are kept, and the round trip is semantic (parse,
//! serialise and re-parse give an equal document), not byte-exact.
//!
//! XML is read and written through `quick-xml` under the caller's
//! [`XmlLimits`](broadcast_common::xml_chars::XmlLimits), so the document,
//! flatten and validation paths need `std`; the time-expression parser in
//! [`time`] is `no_std` + `alloc`. `caption-convert` builds its TTML to
//! WebVTT and SRT conversion and its IMSC writer on this crate; `transmux`
//! packages the documents into media segments.
//!
//! # Quickstart
//!
//! Parse a document under explicit limits and read a paragraph's timing:
//!
//! ```rust
//! use broadcast_common::xml_chars::XmlLimits;
//! use ttml_subtitle::Document;
//!
//! let limits = XmlLimits::for_profile(broadcast_core::Profile::Server)
//!     .with_max_bytes(64 << 20)
//!     .with_max_depth(128)
//!     .with_max_elements(2_000_000)
//!     .with_max_attribute_bytes(64 * 1024)
//!     .with_max_attributes(256);
//! let xml = r#"<tt xml:lang="en" xmlns="http://www.w3.org/ns/ttml"
//!     xmlns:ttp="http://www.w3.org/ns/ttml#parameter"
//!     ttp:contentProfiles="http://www.w3.org/ns/ttml/profile/imsc1.1/text">
//!   <body><div><p begin="0s" end="5s">Hello</p></div></body>
//! </tt>"#;
//! let doc = Document::parse_str(xml, limits).unwrap();
//! let body = doc.tt.body.as_ref().unwrap();
//! assert_eq!(body.divs[0].paragraphs[0].timing.begin.as_deref(), Some("0s"));
//! ```
//!
//! # How do I...
//!
//! - Parse a TTML or IMSC document from a file under explicit limits:
//!   [`Document::parse_str`], `examples/parse_document.rs`.
//! - Walk paragraphs, spans and line breaks in document order, and read the
//!   title: [`document::InlineContent`], [`document::MetadataChild`],
//!   `examples/parse_document.rs`.
//! - Check a document against the IMSC 1.1 Text or Image Profile:
//!   [`Validator`], [`Profile`], [`ImscVersion`],
//!   `examples/validate_document.rs`.
//! - Author a document from typed parts and serialise it:
//!   [`Document`], [`document::PElement`], [`Document::to_xml`],
//!   `examples/from_scratch.rs`.
//! - Resolve timing, referential styling and regions into timed paragraphs:
//!   [`flatten::flatten`], [`flatten::FlattenLimits`],
//!   `examples/flatten_document.rs`.
//! - Find out which styling a flatten did not carry:
//!   [`flatten::Flattened`], `examples/flatten_document.rs`.
//! - Turn a time expression into nanoseconds on the document's timeline:
//!   [`time::parse_time_expression`], [`TimeExpression`],
//!   [`Document::time_context`], `examples/flatten_document.rs`.
//! - Keep vendor attributes and unknown elements through a round trip:
//!   [`ForeignAttribute`], [`UnknownElement`], no example yet.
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
//! The presets: `flatten::FlattenLimits`.
//!
//! # Modules
//!
//! Model and XML: [`document`] (the typed element tree, parse and
//! serialise), [`foreign`] (preserved foreign attributes and unknown
//! elements).
//!
//! Timing and resolution: [`time`] (the time-expression grammar and the
//! timing parameters), [`flatten`] (timed paragraphs for converters).
//!
//! Conformance: [`validation`] (IMSC profile checks).
//!
//! Shared: [`error`] ([`Error`], [`Result`]).
//!
//! # Feature flags
//!
//! - `std` (default): [`document`], [`foreign`], [`flatten`] and
//!   [`validation`], all built on `quick-xml`. Without it only [`error`] and
//!   [`time`] remain (`no_std` + `alloc`).
//!
//! # Spec citations
//!
//! W3C TTML2 (`private/specs-verified/w3c/specs/w3c_ttml2.html`); W3C IMSC
//! 1.1 (`private/specs-verified/w3c/specs/w3c_imsc1.1.html`), with the
//! profile disposition table in
//! `private/specs-verified/w3c/ttml-subtitle/imsc11-profiles.md`; XML 1.0
//! §2.8 and §4.3.3 for the declaration.
#![cfg_attr(not(feature = "std"), no_std)]
#![deny(missing_docs)]
#![cfg_attr(docsrs, feature(doc_cfg))]

extern crate alloc;

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

#[cfg(feature = "std")]
pub mod document;
pub mod error;
#[cfg(feature = "std")]
pub mod flatten;
#[cfg(feature = "std")]
pub mod foreign;
#[cfg(feature = "std")]
mod pull;
pub mod time;
#[cfg(feature = "std")]
pub mod validation;

#[cfg(feature = "std")]
pub use document::{
    AudioElement, BindingAttributes, BodyElement, BrElement, ChunkElement, CoreAttributes,
    DataElement, DivElement, Document, FontElement, HeadElement, ImageElement, InlineContent,
    LayoutElement, PElement, RegionElement, ResourcesElement, SetElement, SourceElement,
    SpanElement, StyleAttributes, StyleElement, StylingElement, TimingAttributes, TtElement,
    TtmAttributes, XmlDeclaration,
};
pub use error::{Error, Result};
#[cfg(feature = "std")]
pub use foreign::{ForeignAttribute, UnknownElement, UnknownNode};
pub use time::TimeExpression;
#[cfg(feature = "std")]
pub use validation::{ImscVersion, Profile, ValidationError, ValidationResult, Validator};

/// Parse a TTML document from a string.
///
/// This is a convenience wrapper around [`Document::parse_str`].
#[cfg(feature = "std")]
pub fn parse(xml: &str, limits: broadcast_common::xml_chars::XmlLimits) -> Result<Document> {
    Document::parse_str(xml, limits)
}
