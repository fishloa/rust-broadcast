#![forbid(unsafe_code)]
#![cfg_attr(docsrs, feature(doc_cfg))]
#![deny(missing_docs)]

//! Sans-IO Microsoft Smooth Streaming (MS-SSTR) engines: a pull client that
//! plays a static or live client manifest to ordered, demuxed samples, and a
//! live origin (feature `server`) that renders the manifest from a
//! `media_plane::Trunk` and resolves fragment requests.
//!
//! [`SmoothClient`] owns everything a Smooth pull does between bytes: manifest
//! fetch and live refresh, `<Protection>` refusal, `StreamIndex` identity
//! across a refresh, stream and quality selection, chunk enumeration, fragment
//! URLs, first-fragment track-id discovery, the synthetic init segment, the
//! `tfxd` timestamp base, the encrypted-fragment probe, retry requests, the
//! live join look-ahead and discontinuities. Manifest syntax is
//! `broadcast-smooth`'s; codec glue and fMP4 demux are `transmux`'s.
//! `broadcast-client` and `multimux` are adapters over this crate. No I/O
//! happens and no clock is read: the host answers each [`Action`], passes its
//! monotonic `broadcast_core::stage::Instant`, paces the retries the client
//! asks for, and supplies every bound ([`SmoothTuning`], the `isobmff`
//! limits). A drop is reported as [`Output::Damage`] beside the
//! [`Output::Dropped`] or [`Output::Discontinuity`] it caused; only
//! `<Protection>` and a manifest with nothing playable are fatal.
//!
//! # Reference pages
//!
//! - [`pages::damage`]: damage reports
//! - [`pages::origin`]: the live origin (feature `server`)
//!
//! # Quickstart
//!
//! Play a committed static presentation, answering every request from its
//! files:
//!
//! ```
//! use broadcast_common::bounded::{Limit, read_file_bounded};
//! use broadcast_common::xml_chars::XmlLimits;
//! use std::path::Path;
//! use broadcast_core::stage::Instant;
//! use smooth_runtime::{Action, Output, SmoothClient, SmoothClientConfig, SmoothTuning};
//!
//! let tuning = SmoothTuning::for_profile(broadcast_core::Profile::Server)
//!     .with_manifest(broadcast_smooth::SmoothLimits::for_profile(broadcast_core::Profile::Server) .with_xml(XmlLimits::for_profile(broadcast_core::Profile::Server) .with_max_bytes(4 << 20) .with_max_depth(32) .with_max_elements(100_000) .with_max_attribute_bytes(128 * 1024) .with_max_attributes(256)) .with_max_chunk_run(100_000) .with_max_codec_private_data_hex_len(65_536))
//!     .with_live_join_fragments(2)
//!     .with_max_fragment_failures(5)
//!     .with_max_manifest_failures(5)
//!     .with_max_refresh_misses(5)
//!     .with_max_held_bytes(32 << 20)
//!     .with_max_fragment_bytes(16 << 20)
//!     .with_max_plan_len(10_000)
//!     .with_refresh_min(std::time::Duration::from_millis(500))
//!     .with_refresh_max(std::time::Duration::from_secs(5));
//! let isobmff_limits = isobmff::Limits::for_profile(broadcast_core::Profile::Server)
//!     .with_max_depth(16)
//!     .with_max_moov_bytes(1 << 20)
//!     .with_max_samples_per_track(1 << 20)
//!     .with_max_sample_bytes(1 << 20)
//!     .with_max_fragment_bytes(1 << 20)
//!     .with_max_metadata_item_bytes(1 << 20)
//!     .with_max_items(1 << 12)
//!     .with_max_properties(1 << 12)
//!     .with_max_references(1 << 12)
//!     .with_max_fragment_samples(1 << 20)
//!     .with_max_item_ranges(1 << 12)
//!     .with_max_zero_width_trun_samples(1 << 16)
//!     .with_max_remembered_indexes(16)
//!     .with_max_carried_box_bytes(0)
//!     .with_max_resync_scan_bytes(1 << 20)
//!     .with_max_mdat_ranges_per_fragment(1 << 10)
//!     .with_max_top_level_boxes(1 << 16);
//! let config = SmoothClientConfig::new("http://origin.example/Manifest", isobmff_limits, tuning);
//! let mut client = SmoothClient::new(config);
//!
//! // One response body each: a manifest or a single fragment, read under a ceiling.
//! const RESPONSE: Limit = Limit::new("Smooth response file", 4 << 20);
//!
//! let now = Instant::from_micros(0);
//! let (mut tracks, mut samples) = (0, 0);
//! while !client.is_ended() {
//!     while let Some(action) = client.poll(now) {
//!         match action {
//!             Action::FetchManifest { id, .. } => {
//!                 let manifest = read_file_bounded(Path::new("../fixtures/smooth/av/Manifest"), RESPONSE)
//!                     .unwrap();
//!                 client.on_manifest(id, &manifest, now);
//!             }
//!             Action::FetchFragment { id, url, .. } => {
//!                 let path = url.path().replace("%28", "(").replace("%29", ")");
//!                 let path = format!("../fixtures/smooth/av{path}");
//!                 let body = read_file_bounded(Path::new(&path), RESPONSE).unwrap();
//!                 client.on_fragment(id, &body, now);
//!             }
//!             _ => {}
//!         }
//!     }
//!     while let Some(output) = client.next_output() {
//!         match output {
//!             Output::Tracks(set) => tracks = set.len(),
//!             Output::Sample { .. } => samples += 1,
//!             Output::Fatal(error) => panic!("{error}"),
//!             _ => {}
//!         }
//!     }
//! }
//! assert_eq!(tracks, 2);
//! assert!(samples > 0);
//! ```
//!
//! # How do I...
//!
//! - Play a static presentation from files: [`SmoothClient`], [`Action`],
//!   [`Output`], `examples/play_static.rs`.
//! - Play a live presentation with manifest refreshes:
//!   [`SmoothClient::next_deadline`], `examples/play_live.rs`.
//! - Retry a failed fetch: [`SmoothClient::on_failure`], [`Output::Retry`],
//!   [`SmoothClient::retry`], `examples/play_static.rs`.
//! - Stop on a fatal error: [`Output::Fatal`], `examples/play_live.rs`.
//! - Choose the video `QualityLevel`: [`QualitySelector`],
//!   [`SmoothClient::select_video_quality`]; no example yet.
//! - Serve a live manifest and its fragments from a trunk:
//!   `server::SmoothOrigin` (feature `server`); no example yet.
//!
//! # Modules
//!
//! - [`client`]: the [`SmoothClient`] engine, its configuration, actions and
//!   outputs.
//! - [`error`]: [`SmoothError`], the fatal outcomes.
//! - `server` (feature `server`): the live origin, `SmoothOrigin`.
//!
//! # Feature flags
//!
//! - `std` (default): the standard library, forwarded to the dependencies.
//! - `server`: the live origin and the `media-plane` dependency; implies `std`.
//!
//! # Spec citations
//!
//! MS-SSTR (the client manifest, the fragment URL template and the `tfxd`
//! box), transcribed in
//! `private/specs-verified/mpeg/transmux/smooth/ms-sstr.md`.

pub mod client;
mod demux;
pub mod error;
#[cfg(feature = "server")]
#[cfg_attr(docsrs, doc(cfg(feature = "server")))]
pub mod server;

pub use client::{
    Action, Dropped, FetchFailure, ManifestFault, Output, QualityInfo, QualitySelector, RequestId,
    Retry, SmoothClient, SmoothClientConfig, SmoothTuning, StreamId,
};
pub use error::SmoothError;
#[cfg(feature = "server")]
pub use server::{
    FragmentLocation, SmoothBody, SmoothOrigin, SmoothOriginConfig, SmoothOriginError,
    SmoothRequest, StreamKey,
};

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

#[cfg(doc)]
/// Reference pages of this crate, the same files as `docs/` in the repository.
pub mod pages {
    #[doc = include_str!("../docs/rustdoc-links.md")]
    #[doc = include_str!("../docs/DAMAGE.md")]
    pub mod damage {}
    #[doc = include_str!("../docs/rustdoc-links.md")]
    #[doc = include_str!("../docs/ORIGIN.md")]
    pub mod origin {}
}
