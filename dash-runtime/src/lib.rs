//! Sans-IO MPEG-DASH (ISO/IEC 23009-1): bounded MPD parsing, lazy segment
//! plans, UTC timing and live-edge arithmetic, a client state machine that
//! plays static and dynamic presentations to ordered `Mp4Demux` samples, and a
//! live-origin ingest engine. It depends on `broadcast-core`, `broadcast-dash`,
//! `broadcast-net`, `broadcast-hls`, `container-probe`, `isobmff`, `jiff`,
//! `mpeg-ts`, `timed-metadata`, `transmux` and `url` (plus `media-plane` under
//! `server`); `broadcast-client` and `multimux` build their DASH paths on it.
//! The crate does no I/O and no clock reads.
//!
//! # Reference pages
//!
//! - [`pages::client`]: how `DashClient` plays static and live presentations,
//!   damage reports, verification and examples
//! - [`pages::coverage`]: the standard, edition and scope table
//! - [`pages::mutation_tables`]: the core, the static and the live client
//!
//! # Quickstart
//!
//! Parse an MPD under caller-supplied bounds and list the segments of one
//! representation. The host still owns every HTTP request and clock reading.
//!
//! ```rust
//! use broadcast_core::ParseWith;
//! use broadcast_dash::Mpd;
//! use broadcast_dash::limits::Limits;
//! use dash_runtime::address::{PlanOptions, plan_representation};
//! use dash_runtime::limits::AddressBounds;
//! use dash_runtime::selection::RepRef;
//!
//! let xml = r#"<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="static"
//!                   mediaPresentationDuration="PT6S">
//!   <Period><AdaptationSet mimeType="video/mp4">
//!     <SegmentTemplate timescale="1000" duration="2000" startNumber="0"
//!                      media="$RepresentationID$/$Number%03d$.m4s"/>
//!     <Representation id="v1" bandwidth="500000"/>
//!   </AdaptationSet></Period>
//! </MPD>"#;
//! let limits = Limits::for_profile(broadcast_core::Profile::Server)
//!     .with_max_bytes(4 << 20)
//!     .with_max_depth(32)
//!     .with_max_elements(100_000)
//!     .with_max_attribute_bytes(8 * 1024)
//!     .with_max_attributes(256)
//!     .with_max_periods(1_000)
//!     .with_max_adaptation_sets(1_000)
//!     .with_max_representations(1_000)
//!     .with_max_timeline_entries(100_000)
//!     .with_max_base_urls(64)
//!     .with_max_segment_urls(100_000);
//! let mpd = Mpd::parse_with(xml.as_bytes(), &limits).unwrap();
//! let options = PlanOptions::new(AddressBounds::for_profile(broadcast_core::Profile::Server)
//!     .with_max_timeline_segments(1_000_000)
//!     .with_max_base_candidates(64));
//! let planned = plan_representation(&mpd, RepRef::at(0, 0, 0), &options).unwrap();
//! assert_eq!(planned.plan.len(), Some(3));
//! ```
//!
//! # How do I...
//!
//! - Parse an MPD and enumerate segment URLs: [`address::plan_representation`],
//!   `examples/list_segments.rs`.
//! - Join a live presentation near its availability window:
//!   [`client::DashClient`], `examples/play_live.rs`.
//! - Play a static presentation to ordered samples with the host doing HTTP:
//!   [`client::DashClient`], `examples/play_static.rs`.
//! - Play a dynamic presentation across live MPD refreshes:
//!   [`client::DashClient`], `examples/play_live.rs`.
//! - Turn `UTCTiming` samples into a wall-clock mapping: [`timing::clock::UtcClock`],
//!   `examples/live_window.rs`.
//! - Choose a representation or switch audio: [`selection`],
//!   `examples/play_static.rs`.
//! - Bound what the parser and planner may read: [`limits`],
//!   `examples/list_segments.rs`.
//! - Seek a presentation: [`client::DashClient::seek_to`].
//! - Play Alternative MPD insertion and replacement events: [`alt_mpd`] and
//!   [`client::DashClient`] (`Action::FetchAlternativeMpd`).
//! - Report CMCD on requests: [`cmcd`], [`client::DashClient::set_cmcd_session`].
//! - Drive a DASH-IF ingest origin: [`ingest`], `examples/ingest_origin.rs`.
//! - Receive or send a DASH-IF Interface-2 presentation:
//!   [`ingest::interface2`], `examples/interface2_loopback.rs`.
//! - Assemble a dynamic MPD from media-plane state: [`server::render_mpd_at`],
//!   `examples/ingest_origin.rs`.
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
//! The presets: the client timings, bounds and pull limits, the segment-addressing bounds and the DASH-IF ingest limits. A preset delivers a damaged unit flagged; dropping it
//! is the caller's opt-in.
//!
//! # Modules
//!
//! Parsing and planning: [`mpd`] (consume-only MPD model), [`address`] (lazy
//! segment plans), [`limits`] (caller-supplied bounds), [`timing`] (UTC clock
//! and availability windows).
//!
//! Playback: [`client`] (state machine, actions, failures), [`selection`]
//! (AdaptationSet and Representation choice), [`alt_mpd`] (ISO/IEC
//! 23009-1:2026 5.16 Alternative MPD events), [`nonlinear`] (Annex L
//! selections), [`supplementary`] (5.8.5.16 supplementary video), [`ari`]
//! (Annex M ARI index) and [`cmcd`] (CTA-5004-B CMCD version 2).
//!
//! Origination: [`ingest`] (DASH-IF Interface-1 sans-IO core and source in
//! [`ingest::cmaf_source`], and both ends of Interface-2 in
//! [`ingest::interface2`]), [`server`]
//! (feature `server`, the live-origin engine).
//!
//! Shared vocabulary: [`error`], [`ingest::IngestError`] (typed failures).
//!
//! # Feature flags
//!
//! - `std` (default): `std::error::Error` impls and the `server` engine.
//! - `server`: the live-origin ingest and manifest assembly, over
//!   `media-plane`.
//! - `serde`: serialize/deserialize on supported model types.
//!
//! # Spec citations
//!
//! ISO/IEC 23009-1:2026 §5.3.9.4 (SegmentTemplate grammar), §5.3.9.5
//! (derivation), §5.6 (BaseURL), §5.8.5.7 (UTCTiming), §5.10.3.3 (`emsg`),
//! DASH-IF IOP v4.3 §4.3.3.2, ETSI EN 300 468 §5.1.1. Private transcriptions:
//! `private/specs-verified/dash/23009-1-2026/`.
#![deny(missing_docs)]
#![forbid(unsafe_code)]
#![cfg_attr(docsrs, feature(doc_cfg))]

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

#[cfg(doc)]
/// Reference pages of this crate, the same files as `docs/` in the repository.
pub mod pages {
    #[doc = include_str!("../docs/rustdoc-links.md")]
    #[doc = include_str!("../docs/CLIENT.md")]
    pub mod client {}
    #[doc = include_str!("../docs/rustdoc-links.md")]
    #[doc = include_str!("../docs/COVERAGE.md")]
    pub mod coverage {}
    #[doc = include_str!("../docs/rustdoc-links.md")]
    #[doc = include_str!("../docs/MUTATION-TABLES.md")]
    pub mod mutation_tables {}
}

pub mod address;
pub mod alt_mpd;
pub mod ari;
pub mod client;
pub mod cmcd;
pub mod error;
pub mod ingest;
pub mod limits;
pub mod mpd;
pub mod nonlinear;
pub mod selection;
#[cfg(feature = "server")]
#[cfg_attr(docsrs, doc(cfg(feature = "server")))]
pub mod server;
pub mod supplementary;
pub mod timing;
