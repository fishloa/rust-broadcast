//! The sans-IO DASH client for static (VOD) presentations
//! (`docs/dash-runtime/DESIGN.md` sections 1, 5 and 7).
//!
//! **Spec:** ISO/IEC 23009-1:2026 5.3.2 (Periods, continuity 5.3.2.4), 5.3.9
//! (segment addressing, `sidx` 5.3.9.5.4), 5.6 (BaseURL), Annex A.9 (playback
//! across Periods); ISO/IEC 14496-12:2026 8.8.4 / 8.14.3 (`moof`/`mdat`, `sidx`).
//! Verbatim text: `private/specs-verified/dash/23009-1-2026/`.
//!
//! [`DashClient`] is the `hls_runtime::client::HlsClient` analogue. The caller
//! drains [`Action`]s, performs the I/O, feeds the answers back and drains
//! [`Output`]s: one [`Manifest`](Output::Manifest) per Period, then the
//! [`Tracks`](Output::Tracks) and ordered [`Samples`](Output::Samples) demuxed
//! through one `transmux::mp4_demux::Mp4Demux` stage per Representation (its
//! init fed once). All selected AdaptationSets play on one timeline (design
//! decision D7); Periods play back to back.
//!
//! What it does, and does not:
//!
//! * Static and dynamic MPDs. A dynamic one needs a UTC clock
//!   ([`DashClient::set_wall_clock`], `UTCTiming` through
//!   [`Action::FetchUtcTiming`], or the response `Date` in [`ResponseMeta`]),
//!   gates every request on the segment's availability, refreshes the MPD
//!   and reports [`Output::ClockSynced`]; see `next_deadline` for timers.
//! * fMP4/CMAF segments only; encrypted, MPEG-2 TS, WebM, subtitle and
//!   trick-mode sets are reported as [`Output::TrackDropped`], never
//!   misplayed.
//! * Retry policy is the caller's. [`DashClient::on_failure`] classifies a
//!   failure ([`FailureClass`]); the caller owns the backoff arithmetic and
//!   calls [`DashClient::retry`]. A resource that fails
//!   `DashConfig::max_segment_failures` times in a row ends the presentation
//!   with [`Output::Fatal`] (the `broadcast-client` per-segment contract for a
//!   VOD playlist).
//! * Init segments are fetched concurrently per Representation and shared by
//!   identical URL and range; `sidx` indexes are fetched before their
//!   Representation's segments are planned; every request is a typed byte
//!   range when the MPD says so.
//! * With `DashConfig::cross_origin_urls = false` every URL the MPD makes the
//!   client request must have the MPD's origin.
//!
//! No clock is read; the `now` arguments are the caller's monotonic clock, as a
//! [`broadcast_core::stage::Instant`] (microseconds on the caller's own epoch).
//!
//! ```
//! use broadcast_core::stage::Instant;
//! use dash_runtime::client::{Action, DashClient, DashConfig, PullLimits};
//! use url::Url;
//! use core::time::Duration;
//! // The caller supplies every bound: the library holds no default.
//! let dash = dash_runtime::client::DashConfig::new(
//!     dash_runtime::client::DashTimings::for_profile(broadcast_core::Profile::Server)
//!         .with_utc_timeout(Duration::from_secs(2))
//!         .with_utc_wait(Duration::from_secs(5))
//!         .with_utc_max_rtt(Duration::from_secs(2))
//!         .with_utc_resync(Some(Duration::from_secs(600)))
//!         .with_host_clock_uncertainty(Duration::from_millis(500))
//!         .with_availability_margin(Duration::ZERO)
//!         .with_early_retry(Duration::from_millis(250))
//!         .with_early_retry_cap(Duration::from_secs(1))
//!         .with_early_grace(Duration::from_secs(1))
//!         .with_min_mpd_refresh(Duration::from_secs(1))
//!         .with_missing_tail_max(Duration::from_millis(50))
//!         .with_forced_resync_min_gap(Duration::from_secs(30))
//!         .with_http_ntp_resolution(Duration::from_millis(1)),
//!     dash_runtime::client::DashBounds::for_profile(broadcast_core::Profile::Server)
//!         .with_rotate_after_failures(2)
//!         .with_max_remembered_done(4096)
//!         .with_address(dash_runtime::limits::AddressBounds::for_profile(broadcast_core::Profile::Server)
//!             .with_max_timeline_segments(1_000_000)
//!             .with_max_base_candidates(64))
//!         .with_utc_max_body_bytes(4096),
//! );
//! let limits = dash_runtime::client::PullLimits::for_profile(broadcast_core::Profile::Server)
//!     .with_policy(broadcast_net::abr::Policy::default())
//!     .with_preferred_audio_language(None)
//!     .with_limits(broadcast_dash::limits::Limits::for_profile(broadcast_core::Profile::Server)
//!         .with_max_bytes(4 << 20)
//!         .with_max_depth(32)
//!         .with_max_elements(100_000)
//!         .with_max_attribute_bytes(8 * 1024)
//!         .with_max_attributes(256)
//!         .with_max_periods(1_000)
//!         .with_max_adaptation_sets(1_000)
//!         .with_max_representations(1_000)
//!         .with_max_timeline_entries(100_000)
//!         .with_max_base_urls(64)
//!         .with_max_segment_urls(100_000))
//!     .with_isobmff_limits(isobmff::Limits::for_profile(broadcast_core::Profile::Server)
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
//!         .with_max_top_level_boxes(1 << 16))
//!     .with_max_segment_bytes(64 << 20)
//!     .with_max_inflight_segments(4)
//!     .with_max_segment_failures(8)
//!     .with_max_init_failures(8);
//!
//!
//! let at = |us: u64| Instant::from_micros(us);
//! let mut client = DashClient::new(dash_runtime::client::DashClientConfig::new(Url::parse("https://origin.example/vod/manifest.mpd").unwrap(), dash, (limits).with_max_queued_output_bytes(core::num::NonZeroUsize::MAX)));
//! let Some(Action::FetchMpd { url, .. }) = client.poll(at(0)) else { unreachable!() };
//! assert_eq!(url.as_str(), "https://origin.example/vod/manifest.mpd");
//! // The MPD is requested once until the caller reports a failure and retries.
//! assert!(client.poll(at(0)).is_none());
//! ```

mod action;
pub mod config;
pub(crate) mod demux;
mod engine;
mod error;
mod meta;
mod output;
#[cfg(test)]
pub(crate) mod test_support;
mod utc_sampler;

pub use action::{Action, MpdValidators, RepId, ResourceId, UtcId, UtcMethod};
pub use config::{
    DashBounds, DashClockPolicy, DashConfig, DashConfigError, DashTimings, PullLimits,
    PullLimitsError,
};
pub use engine::{DashClient, DashClientConfig, StateSize};
pub use error::{Error, FailureClass, FailureKind, FatalKind, Rejection, Result};
pub use meta::{ResponseMeta, UtcResponse};
pub use output::{AudioRendition, DropCause, ManifestSelection, Notice, Output, VariantInfo};
