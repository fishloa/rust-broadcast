//! MPEG-DASH manifest syntax, per ISO/IEC 23009-1:2026 (sixth edition): the
//! typed MPD model ([`Mpd`], [`Period`], [`AdaptationSet`],
//! [`Representation`], the `SegmentBase`/`SegmentList`/`SegmentTemplate`
//! addressing layers with `SegmentTimeline`, `UTCTiming`, `EventStream`,
//! `ContentProtection` and the descriptor lists), a bounded parser, and
//! [`Mpd::to_xml`], the parser's exact inverse for everything it can
//! represent. Around the model sit the pieces every segment description
//! needs: attribute inheritance down Period > AdaptationSet > Representation
//! ([`inherit`]), the `$Identifier$`/`%0Nd` template grammar ([`template`]),
//! and the `xs:duration` and `xs:dateTime` readers ([`duration`],
//! [`xs_datetime`]).
//!
//! The crate is the syntax layer of DASH, kept below the container hub: it
//! plans, addresses and fetches nothing, reads no clock and talks to no
//! server; that is `dash-runtime`'s `DashClient` and `broadcast-client`'s
//! job, and `transmux` renders its MPDs through this crate. It depends on
//! `broadcast-core` and on `broadcast-common`'s bounded XML reader (the one
//! shared with the Smooth Streaming manifest reader), and is `std` only.
//! Every bound on a hostile document is the caller's [`limits::Limits`], and
//! a construct the model cannot represent is kept as a typed [`Unsupported`]
//! rather than dropped silently.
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
//! The preset: [`limits::Limits`]. A preset delivers a damaged unit flagged;
//! dropping it is the caller's opt-in.
//!
//! # Quickstart
//!
//! Parse a static MPD, walk to its Representations, and render it back:
//!
//! ```
//! use broadcast_core::ParseWith;
//! use broadcast_dash::limits::Limits;
//! use broadcast_dash::{Mpd, PresentationType};
//!
//! let xml = r#"<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="static"
//!     profiles="urn:mpeg:dash:profile:isoff-live:2011"
//!     mediaPresentationDuration="PT6S" minBufferTime="PT2S">
//!   <Period id="0">
//!     <AdaptationSet contentType="video" mimeType="video/mp4">
//!       <SegmentTemplate timescale="1000" duration="2000" startNumber="1"
//!           initialization="init-$RepresentationID$.mp4"
//!           media="seg-$RepresentationID$-$Number%03d$.m4s"/>
//!       <Representation id="v720" bandwidth="3000000" codecs="avc1.64001f"
//!           width="1280" height="720"/>
//!     </AdaptationSet>
//!   </Period>
//! </MPD>"#;
//!
//! let limits = Limits::for_profile(broadcast_core::Profile::Server)
//!     .with_max_bytes(1 << 20)
//!     .with_max_depth(32)
//!     .with_max_elements(10_000)
//!     .with_max_attribute_bytes(8 * 1024)
//!     .with_max_attributes(256)
//!     .with_max_periods(100)
//!     .with_max_adaptation_sets(100)
//!     .with_max_representations(100)
//!     .with_max_timeline_entries(100_000)
//!     .with_max_base_urls(16)
//!     .with_max_segment_urls(100_000);
//! let mpd = Mpd::parse_with(xml.as_bytes(), &limits)?;
//! assert_eq!(mpd.kind, PresentationType::Static);
//! let set = &mpd.periods[0].adaptation_sets[0];
//! assert_eq!(set.representations[0].id, "v720");
//! assert_eq!(set.representations[0].bandwidth, 3_000_000);
//!
//! let rendered = mpd.to_xml()?;
//! assert_eq!(Mpd::parse_with(rendered.as_bytes(), &limits)?, mpd);
//! # Ok::<(), broadcast_dash::MpdError>(())
//! ```
//!
//! # How do I...
//!
//! - Parse an MPD and list its Periods, AdaptationSets and Representations:
//!   [`Mpd`] with [`ParseWith`](broadcast_core::ParseWith),
//!   [`limits::Limits`], `examples/parse_mpd.rs`.
//! - Build an MPD in code and write it as XML: [`Mpd`], [`Period`],
//!   [`AdaptationSet`], [`Representation`], [`SegmentTemplate`],
//!   [`Mpd::to_xml`], `examples/build_mpd.rs`.
//! - Resolve a Representation's effective Segment information through
//!   inheritance: [`inherit::resolve_segment_info`],
//!   [`inherit::SegmentInfo`], `examples/segment_urls.rs`.
//! - Expand a `SegmentTemplate` into Segment URLs:
//!   [`template::substitute`], [`SegmentTimeline`],
//!   `examples/segment_urls.rs`.
//! - Read a live MPD's availability window and update period:
//!   [`Mpd`] `availability_start_time` and `time_shift_buffer_depth`,
//!   [`PresentationType::Dynamic`],
//!   [`xs_datetime::format_xs_datetime`], `examples/live_mpd.rs`.
//! - Write an `xs:duration`: [`duration::xs_duration`],
//!   `examples/live_mpd.rs`.
//! - Read an `xs:duration`: [`duration::parse_iso8601_duration`]; no example
//!   yet.
//! - Merge the attributes a Representation inherits from its
//!   AdaptationSet: [`inherit::effective_common`]; no example yet.
//! - Identify a `UTCTiming` scheme and whether it needs a request:
//!   [`utc_timing::UtcScheme`]; no example yet.
//! - Read a Role or decide whether an `EssentialProperty` is understood:
//!   [`descriptors::Role`], [`descriptors::find`],
//!   [`descriptors::essential_understood`]; no example yet.
//! - Check a template before use: [`template::scan_media`],
//!   [`template::TemplateFault`]; no example yet.
//!
//! # Modules
//!
//! The model: [`model`] (the MPD element tree, re-exported at the root),
//! [`error`] ([`MpdError`], [`Unsupported`], [`Limit`]), [`limits`] (the
//! caller's parse bounds).
//!
//! Segment description: [`inherit`] (attribute inheritance and defaults),
//! [`template`] (template scanning and substitution).
//!
//! Vocabulary and time: [`descriptors`] (scheme URIs and the role,
//! continuity, URL-parameter and essential-property readers),
//! [`utc_timing`] (`UTCTiming` scheme identity), [`duration`]
//! (`xs:duration`), [`xs_datetime`] (`xs:dateTime` and NTP timestamps).
//!
//! # Feature flags
//!
//! None.
//!
//! # Spec citations
//!
//! ISO/IEC 23009-1:2026 clause 5.3 (MPD, Period, AdaptationSet,
//! Representation), 5.3.9 (Segment information, inheritance, templates and
//! timelines), 5.8 (descriptors, including 5.8.5.7 `UTCTiming`) and the Annex
//! B schema, transcribed under `private/specs-verified/dash/23009-1-2026/`;
//! W3C XML Schema Part 2 `xs:duration` and `xs:dateTime`. The writer is
//! validated against the sixth edition's XSD.
#![forbid(unsafe_code)]
#![deny(missing_docs)]

pub mod descriptors;
pub mod dropped;
pub mod duration;
pub mod error;
pub mod inherit;
pub mod limits;
pub mod model;
mod parse;
pub mod template;
pub mod utc_timing;
mod write;
pub mod xs_datetime;

pub use dropped::Dropped;
pub use error::{Limit, MpdError, Unsupported};
pub use model::*;

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
