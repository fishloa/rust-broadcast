//! Sans-IO HTTP Live Streaming engines: a playback client and a live origin.
//! The client follows RFC 8216 and its second edition (RFC 8216bis, the
//! Internet-Draft of 1 May 2026): Low-Latency HLS with Blocking Playlist
//! Reload, Partial Segments, preload hints and Playlist Delta Updates, fMP4
//! (CMAF) and classic MPEG-TS segments, and whole-segment AES-128. The
//! origin (feature `server`) renders media and multivariant playlists and
//! resolves blocking-reload and part-availability requests straight from a
//! `media_plane::Trunk`, without a second copy of the media.
//!
//! Playlist syntax is `broadcast-hls`; segments are demuxed through
//! `transmux` (`Mp4Demux` per init segment, `StreamingTsDemux` for TS).
//! `broadcast-client` builds its HLS source on the client and `multimux`
//! serves its LL-HLS routes through the origin. Neither engine opens a socket
//! or reads a clock: the client tells the caller what to fetch and when to
//! wait, the caller performs the GET and feeds the bytes back, and every bound
//! ([`client::ClientBounds`], the playlist and demux limits) is the caller's.
//! Reading is best effort: a skipped segment, a degraded playlist line or a
//! damaged sample is an [`client::Output::Damage`] report in order with the
//! samples, and the caller's damage policy decides whether it stops the pull.
//!
//! # Quickstart
//!
//! Play an on-demand fMP4 Media Playlist, handing the client the playlist
//! text and the segment files by hand:
//!
//! ```rust
//! use hls_runtime::client::{Action, HlsClient, Output};
//! use url::Url;
//!
//! let playlist = "#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:0\n\
//!     #EXT-X-PLAYLIST-TYPE:VOD\n#EXT-X-MAP:URI=\"init.mp4\"\n\
//!     #EXTINF:1.000000,\nindex0.m4s\n#EXTINF:1.000000,\nindex1.m4s\n#EXTINF:1.000000,\nindex2.m4s\n\
//!     #EXT-X-ENDLIST\n";
//!
//! // The caller's bounds for classic-TS segments: 4 MiB of probe
//! // backlog per PID, 64 MiB across PIDs, 4 MiB for PIDs no PMT has claimed.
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
//!     Url::parse("http://origin/live/index.m3u8").unwrap(),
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
//!         .with_max_playlist_failures(broadcast_net::backoff::RetryLimit::AtMost(core::num::NonZeroU32::new(8).unwrap())), isobmff::Limits::for_profile(broadcast_core::Profile::Server)
//!             .with_max_depth(16)
//!             .with_max_moov_bytes(1 << 20)
//!             .with_max_samples_per_track(1 << 20)
//!             .with_max_sample_bytes(1 << 20)
//!             .with_max_fragment_bytes(1 << 20)
//!             .with_max_metadata_item_bytes(1 << 20)
//!             .with_max_items(1 << 12)
//!             .with_max_properties(1 << 12)
//!             .with_max_references(1 << 12)
//!             .with_max_fragment_samples(1 << 20)
//!             .with_max_item_ranges(1 << 12)
//!             .with_max_zero_width_trun_samples(1 << 16)
//!             .with_max_remembered_indexes(16)
//!             .with_max_carried_box_bytes(0)
//!             .with_max_resync_scan_bytes(1 << 20)
//!             .with_max_mdat_ranges_per_fragment(1 << 10)
//!             .with_max_top_level_boxes(1 << 16),
//! ));
//! // The first action is always a plain playlist GET.
//! assert!(matches!(client.poll(), Some(Action::FetchPlaylist(_))));
//! client.on_playlist(playlist.as_bytes()).unwrap();
//!
//! let (mut init, mut samples) = (0, 0);
//! loop {
//!     while let Some(action) = client.poll() {
//!         if let Action::FetchResource { id, url, .. } = action {
//!             let file = url.path_segments().and_then(|s| s.last()).unwrap();
//!             // One response body: a small CMAF segment, read under an explicit ceiling.
//!             let path = format!("../fixtures/hls/cmaf-fmp4/{file}");
//!             let bytes = broadcast_common::bounded::read_file_bounded(
//!                 std::path::Path::new(&path),
//!                 broadcast_common::bounded::Limit::new("CMAF segment file", 4 << 20),
//!             )
//!             .unwrap();
//!             client.on_resource(id, &bytes).unwrap();
//!         }
//!     }
//!     let mut progressed = false;
//!     while let Some(out) = client.next_output() {
//!         progressed = true;
//!         match out {
//!             Output::Init(_) => init += 1,
//!             Output::Samples { samples: s, .. } => samples += s.len(),
//!             _ => {}
//!         }
//!     }
//!     if !progressed {
//!         break;
//!     }
//! }
//! assert_eq!(init, 1, "exactly one init precedes the samples");
//! assert!(samples > 0, "real H.264 and AAC access units came out");
//! ```
//!
//! # How do I...
//!
//! - Play an on-demand fMP4 playlist: [`client::HlsClient`],
//!   [`client::Output`], `examples/play_vod.rs`.
//! - Follow a live LL-HLS playlist with blocking reloads and parts:
//!   [`client::Action::FetchPlaylist`], [`client::HlsClient::on_playlist`],
//!   `examples/client_stepping.rs`.
//! - Retry or give up on a failed fetch: [`client::HlsClient::on_failure`],
//!   [`client::FailureVerdict`], [`client::HlsClient::retry_resource`],
//!   `examples/fetch_failures.rs`.
//! - Skip a missing segment and read the damage report:
//!   [`client::HlsClient::skip_resource_due_to`], [`client::SkipReason`],
//!   `examples/fetch_failures.rs`.
//! - Know when to poll again: [`client::Action::Wait`],
//!   `examples/client_stepping.rs`.
//! - Supply AES-128 keys: [`client::Action::FetchKey`],
//!   [`client::HlsClient::on_key`]; no example yet.
//! - Serve LL-HLS playlists and parts from a trunk: [`server::HlsOrigin`],
//!   [`server::HlsRequest`], `examples/origin_playlist.rs`.
//! - Hold a blocking-reload request until the media exists:
//!   [`server::BlockingQuery`], `media_plane::egress::EgressResponse::Await`,
//!   `examples/origin_playlist.rs`.
//! - Render a multivariant playlist: [`server::master_playlist_m3u8`],
//!   `examples/origin_playlist.rs`.
//! - Resume an origin's numbering after a restart:
//!   [`server::HlsContinuation`]; no example yet.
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
//! The presets: `ClientBounds`(client::ClientBounds) and `HlsOriginConfig`(server::engine::HlsOriginConfig). A preset delivers a damaged unit flagged; dropping it
//! is the caller's opt-in.
//!
//! # Modules
//!
//! Playback: [`client`] (the [`client::HlsClient`] state machine, its actions,
//! outputs, bounds and errors).
//!
//! Origin (feature `server`): [`server`] (the [`server::HlsOrigin`] engine,
//! playlist rendering and rendition declarations), [`server::resource`] (the
//! init, segment, part and I-frame resource names), [`server::event`] (`emsg`
//! boxes spliced into a resolved segment).
//!
//! # Feature flags
//!
//! - `std` (default): links the standard library; without it the client core
//!   is `no_std` + `alloc`. It does not enable `server`.
//! - `server`: the origin engine and the `media-plane` dependency; implies
//!   `std`. Both `origin_playlist` and `client_stepping` need it.
//! - `serde`: `Serialize` on the public action, output and id types.
//!
//! # Spec citations
//!
//! RFC 8216bis §6.2.5.2 (Blocking Playlist Reload) and the Partial Segment,
//! preload hint, delta update and rendition report clauses
//! (`private/specs-verified/ietf/specs/ietf_draft_pantos_hls_rfc8216bis.txt`);
//! RFC 8216 for classic TS-segment playback
//! (`private/specs-verified/ietf/specs/ietf_rfc8216_hls.txt`); Apple's HLS
//! timed metadata for SCTE-35 as `EXT-X-DATERANGE`
//! (`private/specs-verified/hls/apple/apple_hls_timed_metadata.html`); ANSI/SCTE
//! 214-1:2024 §7.7.3 for inband `emsg`; RFC 3986 and RFC 3339 through `url` and
//! `jiff`.
#![cfg_attr(not(feature = "std"), no_std)]
#![forbid(unsafe_code)]
#![deny(missing_docs)]
#![cfg_attr(docsrs, feature(doc_cfg))]

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

extern crate alloc;

pub mod client;
#[cfg(feature = "std")]
mod instance;
#[cfg(feature = "std")]
pub use instance::process_unique_instance;
#[cfg(feature = "server")]
#[cfg_attr(docsrs, doc(cfg(feature = "server")))]
pub mod server;

/// The RFC this crate's client behaviour implements against.
pub const SPEC: &str = "RFC 8216bis (HTTP Live Streaming 2nd Edition, draft-pantos-hls-rfc8216bis)";
