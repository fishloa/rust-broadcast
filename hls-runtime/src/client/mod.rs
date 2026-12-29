//! LL-HLS playback client engine — a sans-IO Low-Latency HLS (RFC 8216bis)
//! client (issue #717, slices 2-4; the `client` module of `hls-runtime`).
//!
//! [`HlsClient`] is a driveable, caller-driven state machine — the same
//! sans-IO shape as `srt-runtime` (issue #565): the core never opens a socket
//! or reads a clock. The caller drains [`Action`]s (what to fetch, and how),
//! performs the IO itself, and feeds the response back in via
//! [`HlsClient::on_playlist`] / [`HlsClient::on_resource`] /
//! [`HlsClient::on_failure`], which returns the [`FailureVerdict`] (retry, give
//! up, or skipped) against the caller's [`ClientBounds`]; decoded [`Output`]s (the init segment, then
//! ordered access units) drain out via [`HlsClient::next_output`].
//!
//! # Reuse, not re-description
//!
//! This module defines **no playlist model of its own**. Parsing is
//! [`broadcast_hls::MediaPlaylist::parse`] (issue #717 slice 1 — the
//! symmetric inverse of the LL-HLS origin's own `to_m3u8()` renderer, so
//! origin and client share one wire model); demuxing a fetched CMAF part or
//! segment into access units is [`transmux::mp4_demux::Mp4Demux`], one stage
//! per init segment. `client` holds only
//! the client **engine**: the reload scheduler, the fetch pipeline
//! (prefetch/byte-range/dedup), and the output ordering — see
//! [`HlsClient`]'s docs for the full behaviour.
//!
//! # Zero IO in the core
//!
//! No `tokio`/`reqwest`/socket dependency in [`HlsClient`] itself, ever —
//! it is driveable by hand (see the crate's `hls-runtime/tests/it/origin_loop.rs` for a
//! complete in-process example against a real
//! `transmux::ll_hls::LlHlsSegmenter` origin) with zero IO dependencies at
//! all (verified by the `--no-default-features` gate).
//!
//! # Example
//!
//! ```
//! use hls_runtime::client::{Action, HlsClient};
//! use url::Url;
//!
//! // The caller's bounds for classic-TS segments.
//! let ts_limits = transmux::TsDemuxLimits::for_profile(broadcast_core::Profile::Headend)
//! .with_max_probe_backlog_bytes(4 << 20)
//! .with_max_probe_backlog_total_bytes(64 << 20)
//! .with_max_unattributed_bytes(4 << 20)
//! .with_max_degraded_events(1 << 20)
//! .with_max_programs(512)
//! .with_max_es_pids(2048)
//! .with_max_pes_total_bytes(64 << 20)
//! .with_damaged_units(transmux::UnitLossPolicy::DeliverFlagged);
//! let mut client = HlsClient::new(hls_runtime::client::HlsClientConfig::new(
//!     Url::parse("http://origin/live/stream.m3u8").unwrap(),
//!     ts_limits,
//!     broadcast_hls::limits::Limits::for_profile(broadcast_core::Profile::Server)
//!         .with_max_playlist_bytes(4 << 20)
//!         .with_max_segments(1_000_000)
//!         .with_max_segment_bytes(64 << 20),
//!     hls_runtime::client::ClientBounds::for_profile(broadcast_core::Profile::Server)
//!         .with_max_pending_keyed_bytes(1 << 20)
//!         .with_max_pending_demux_bytes(1 << 20)
//!         .with_max_pending_errors(16)
//!         .with_max_init_slots(8)
//!         .with_max_init_bytes(1 << 20)
//!         .with_max_reported_diagnostics(64)
//!         .with_max_reload_wait(core::time::Duration::from_secs(10))
//!         .with_reload_divisor(core::num::NonZeroU32::MIN.saturating_add(1))
//!         .with_demux_feed_bytes(core::num::NonZeroUsize::MIN.saturating_add(65_535))
//!         .with_max_outstanding_resource_fetches(core::num::NonZeroUsize::MIN.saturating_add(31))
//!         .with_max_segment_failures(8)
//!         .with_max_playlist_failures(broadcast_net::backoff::RetryLimit::AtMost(core::num::NonZeroU32::new(8).unwrap())),
//!     isobmff::Limits::for_profile(broadcast_core::Profile::Server)
//!         .with_max_depth(16)
//!         .with_max_moov_bytes(1 << 20)
//!         .with_max_samples_per_track(1 << 20)
//!         .with_max_sample_bytes(1 << 20)
//!         .with_max_fragment_bytes(1 << 20)
//!         .with_max_metadata_item_bytes(1 << 20)
//!         .with_max_items(1 << 12)
//!         .with_max_properties(1 << 12)
//!         .with_max_references(1 << 12)
//!         .with_max_fragment_samples(1 << 20)
//!         .with_max_item_ranges(1 << 12)
//!         .with_max_zero_width_trun_samples(1 << 16)
//!         .with_max_remembered_indexes(16)
//!         .with_max_carried_box_bytes(0)
//!         .with_max_resync_scan_bytes(1 << 20)
//!         .with_max_mdat_ranges_per_fragment(1 << 10)
//!         .with_max_top_level_boxes(1 << 16),
//! ));
//! // The caller performs this GET; here we just inspect the first action.
//! match client.poll() {
//!     Some(Action::FetchPlaylist(req)) => {
//!         assert_eq!(req.url.as_str(), "http://origin/live/stream.m3u8");
//!         assert!(req.blocking.is_none()); // nothing fetched yet, so no LL info.
//!     }
//!     other => panic!("unexpected first action: {other:?}"),
//! }
//! ```

mod action;
#[cfg(feature = "std")]
mod audio;
mod engine;
mod error;
mod output;
mod session;
mod url;
mod window;

pub use action::{Action, BlockingReload, KeyId, PlaylistRequest, ResourceId};
#[cfg(feature = "std")]
pub use audio::{AudioChoice, AudioMode, AudioRendition};
pub use engine::{
    ClientBounds, FailedFetch, FailureVerdict, HlsClient, HlsClientConfig, SkipReason,
};
pub use error::{Error, Result};
pub use output::{MasterSelection, Output, RenditionInfo, VariantInfo};
pub use session::{FetchId, HlsSession, Notice, Request, SessionError, SessionLimits};
