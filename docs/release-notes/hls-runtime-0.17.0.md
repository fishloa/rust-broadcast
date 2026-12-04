# hls-runtime 0.17.0

_Released 2026-12-04._

### Fixed

- Spliced SCTE 35 `emsg` boxes are version 1 with `presentation_time` relative to PeriodStart, and an unknown duration is written as `0xFFFFFFFF` and read back as unknown (214-1 2024 §7.7.1(2), §7.7.3(4)); the event-box citation names that part.
- `HlsOrigin::stream_in_progress_segment` returns the public number its `seg-` name carries (it added the Media Sequence offset a second time); `HlsOrigin::internal_sequence(MediaSequence)` is the one public-to-Trunk conversion, replacing the private `internal_seq` (R11-h, #4711).
- The I-frame playlist rejects an `_HLS_msn` more than two past its last segment (it has no Partial Segments), where it accepted three (RFC 8216bis section 6.2.5.2, R8-16, #4707).
- A segment, part and init resource name has one spelling: a track, instance, generation, number or part index with a sign or a leading zero (`seg-1-+7.m4s`, `seg-1-07.m4s`) names nothing and no longer aliases the canonical name (#4622).
- The opt-in segment-duration check measures the stating track's span (`transmux::segmenter::stating_track`: video, then audio, then any other, the rule every segmenter states a segment's duration by) instead of the longest track, so audio running past the video is no finding.
- A classic TS segment is demuxed in pieces of `ClientBounds::demux_feed_bytes`, drained between pieces, instead of fed whole (#4368). A segment's samples now arrive as several `Output::Samples` batches when it is larger than one piece.
- The memory of already-reported playlist diagnostics holds an eight-byte digest per diagnostic, never the line text, and is cleared when it reaches `max_reported_diagnostics` (#4370).
- A master playlist none of whose variants has a usable URI returned `Error::NoSuchVariant` until the shared selection model went in, and then panicked on an empty list. It is `Error::NoSuchVariant` again (found by the `hls_client_feed` fuzz target).
- A damaged segment reaches the player as exactly one report: the
  streaming MP4 reader's own `DemuxEvent::Damage`, forwarded as it arrived,
  instead of that report plus one derived from the demuxer's degradation
  signal. The whole-segment pass and the TS path forward the TS reader's
  report unchanged, which is already one per fault.

### Breaking

- `Error::InitSlotsFull` and `Error::FurtherErrors` are new variants: a new `EXT-X-MAP` is refused (its segments wait) while every init slot is in flight or bound to an undelivered segment, and errors past `ClientBounds::max_pending_errors` coalesce under their own kind. A zero cap holds none and counts them in `HlsClient::errors_dropped` (#4710).
- A merged `EXT-X-SKIP` view is trimmed from the old end to the caller's `max_segments` and reported as damage; a delta that cannot be merged falls back to a full reload (#4710).
- A preload hint names its range by the held text: absent `BYTERANGE-START` is 0, absent `BYTERANGE-LENGTH` runs to the last byte position, and a hint never moves the sub-range cursor. Bytes of one resource already delivered are never demuxed twice (R10-1, R10-11).
- One segment with an unusable key URI or an overflowing byte range is skipped instead of abandoning the playlist; the VOD still ends and a live stream still queues its reload. Skipping an already requested segment no longer advances the cursor, `let _ =` no longer drops `DamagePolicy::Fail` stops, and a failed decrypt leaves no stale draining MSN (R10-2, R10-12, R10-13, R10-14).
- A blocking reload names `_HLS_part` only for a playlist with partial segments, and an unchanged reply is paced by a `Wait` (R10-3, R10-7).
- The open segment's `EXT-X-DISCONTINUITY` is carried (R10-6); an `EXT-X-MAP` on MPEG-TS segments supplies their PAT and PMT (R10-8); one admission and eviction rule keeps `max_init_slots` on every path and never evicts a slot in flight or bound (R10-9, R10-10).
- `Action::FetchResource::byte_range` is `Option<broadcast_core::range::ByteRange>` (was `broadcast_net::range::ByteSpan`); the serialised form is unchanged. A `BYTERANGE` of length 0 still resolves to no range (the resource is fetched whole) and advances no cursor. `broadcast_hls::ByteRange` is now `SubRange` (#4672).
- `media_plane::ids::PartIndex` is gone: the origin's part names and resources use `broadcast_hls::PartIndex`, the type the client already used.
- `HlsClient::poll_timeout(now)` is `next_deadline(now)`; `on_error(id)` is `on_abandoned(id)` (it ends a fetch's bookkeeping without counting a failure); `on_key_error(id)` is `on_key_failure(id)`. A `timed_metadata::MediaTime` argument or field is built with `MediaTime::from_90khz_ticks` and read with `ticks_90khz()`.
- Follows the broadcast-core 0.1 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
- `server::HlsOriginConfig::new` takes `max_frame_rate_millihertz`, the ceiling above which a measured per-segment frame rate is dropped; the 300 Hz sanity cap is the caller's (#4583).
- `client::VariantPolicy`, `client::choose_variant` and `server::{Generation, PartIndex, SegmentSeq}` are no longer re-exported; use `broadcast_net::abr::{Policy, choose_variant}` and `media_plane::ids` (#4560).
- The client owns its failure verdict, as the DASH and Smooth engines do (#4243): `HlsClient::on_failure(FailedFetch, Failure) -> Result<FailureVerdict>` counts consecutive failures per Part/Segment and of the Playlist reload and answers `Retry { attempt }`, `GiveUp { last }` (a VOD segment, or the Playlist) or `Skipped { last }` (a live Part/Segment: the client has skipped it, published the loss and queued the discontinuity). `ClientBounds` gains the required `max_segment_failures` and `max_playlist_failures` (`0` makes the first failure final, `u32::MAX` retries forever); a count is cleared by the resource's delivery, a timeline restart or a discontinuity, and the Playlist's by an accepted playlist. `HlsClient::on_error` stays as the uncounted "this fetch ended" call (a reconnect).
- Runtime modules are imported from `broadcast_net` (was `broadcast_common`), a dependency swap only (#4403).
- `ClientBounds` gains the required `max_outstanding_resource_fetches`: the client hands out at most that many Part/Segment fetches before an answer, and works through the rest of a long playlist in playlist order as answers return (a failed fetch's `retry_resource` waits for a free slot too). Before, every segment of a VOD or EVENT playlist was requested in one `on_playlist` (2000 outstanding in the engine test, 3 now). #4368
- `HlsClientConfig::new` takes the ISO BMFF reader's `isobmff_limits` and `HlsOriginConfig::new` takes `isobmff_limits` and `init_history` (the superseded init segments kept resolvable by name), all the caller's with no default; `client::DEFAULT_ISOBMFF_LIMITS` and the origin's fixed `INIT_HISTORY` are deleted (#4489, #4387).
- The client's bounds are the caller's (#4387, #4370, #4371, #4368): `HlsClientConfig::new(url, max_queued_output_bytes, limits, bounds)` takes the parser `Limits` and a `ClientBounds` (pending keyed and demux bytes, queued errors, init slots, init size, remembered diagnostics, reload ceiling and divisor, demux piece size), none with a default; `HlsClient`'s `MAX_PENDING_*`, `MAX_INIT_SLOTS`, `MAX_RELOAD_WAIT_MS`, `RELOAD_WAIT_DIVISOR` and `DEMUX_FEED_BYTES` constants are deleted. A Media Initialization Section over `max_init_bytes` is refused as `Error::ResourceTooLarge`.
- `media-plane` is no longer linked by a client build (#4438): the origin engine (`server`) is behind the new `server` feature, which `std` does not enable. Enable `server` to use `hls_runtime::server`. The `origin_playlist` and `client_stepping` examples require it.
- The origin engine reads no clock (#4431, #4387): `HlsOriginConfig::new` takes the per-origin `instance` token and `max_cached_renders` (the render-cache bound, `0` caches nothing); `HlsOriginConfig::with_instance`, the wall-clock `next_instance_token`, the `MAX_CACHED_RENDERS` constant and `server::BLOCKING_RELOAD_TIMEOUT` are deleted, and `playlist_reload_timeout(origin, floor)` takes the floor from the caller. `tests/it/no_clock_guard.rs` pins that no clock is read.
- `HlsClientConfig::isobmff_limits` carries the ISO BMFF reader's caps (#4377).
- `HlsClientConfig::new` takes the required `max_queued_output_bytes: NonZeroUsize` (no default): once the queued output reaches it `poll` hands out no fetch until `next_output` drains it. `HlsClient::queued_output_bytes`/`output_backlogged` report it (#4367).
- `HlsClientConfig::new(playlist_url, max_queued_output_bytes, ts_demux)` also takes the classic-TS demux bounds (`transmux::TsDemuxLimits`); `HlsClientConfig::max_pes_unit_bytes` and `with_max_pes_unit_bytes` are replaced by the `ts_demux` field. The origin demuxes its own TS segments within bounds taken from the segment's length (#4378).
- `VariantPolicy` is deleted: the master-playlist limits are
  `broadcast_common::abr::Policy` now (`HlsClientConfig::variant_policy` and
  `with_variant_policy` take it; `max_bandwidth` is a `u64` and
  `supported_codecs` an `Option<Vec<String>>`), and `hls_runtime::client::VariantPolicy`
  is a one-release alias of it. `choose_variant` moved to
  `broadcast_common::abr::choose_variant` over `[abr::Variant]` (re-exported
  from `hls_runtime::client` unchanged).
- `VariantInfo` carries its declaration as `abr::Variant` in a `variant` field
  instead of the `bandwidth`, `average_bandwidth`, `resolution` and `codecs`
  fields (`with_resolution_opt`/`with_codecs_opt`/`with_audio_group_opt` attach
  an optional declaration; `new`, `with_average_bandwidth` and `with_resolution` take the typed `Bandwidth`, `AverageBandwidth` and `Resolution`, not bare integers and a tuple); `MasterSelection` adds `variant`, the chosen
  variant's declaration, and the fMP4 path demuxes through
  `transmux::segment_demux::SegmentDemux` instead of its own stage (issue #4244).
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- The client engine's `poll_timeout` takes and returns `broadcast_core::stage::Instant` (the type `broadcast_common::stage::Timestamp` became when `Stage` moved to `broadcast-core`) for the host's monotonic clock reading, not a `broadcast_common::stage::Timestamp`. Migration: import `Instant` from `broadcast_core::stage` (the constructors, `ZERO` and arithmetic are the same) (#4485, #4513).
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.

### Changed

- README describes the fMP4/CMAF segments as accepted by Apple's `mediastreamvalidator` and read back by GPAC, Bento4 and FFmpeg; no ISO/IEC 23000-19 clause is claimed (#4548).
- The client reads HLS syntax only through `broadcast-hls` (#4233): the key in effect at each `#EXT-X-MAP` comes from `MediaPlaylist::keys_at_maps`, the `KEYFORMAT` of a carried key tag from `SessionKey::effective_keyformat` over `MediaSegment::key_tags`, and the Multivariant-or-Media decision from `PlaylistKind::of`. The line scans and the one-segment probe playlists they parsed are deleted; behaviour is unchanged.
- `HlsClient::skip_resource` returns `Result<()>`: a `DamagePolicy` that fails
  on the report stops the client with `Error::Damage` instead of the loss
  being ignored.
- `broadcast-client`'s HLS source maps a policy refusal to
  `EventKind::DamageRefused` (publishing the report first) and passes the fetch
  status through as the `SkipReason`, rather than retrying onto the same
  damage.
- The playback client demuxes with one streaming `transmux::mp4_demux::Mp4Demux` per Media Initialization Section instead of building an `init + segment` buffer and running a whole-input demuxer over it for every fetched Part/Segment: the init is fed once and each body in bounded pieces, so a segment's samples no longer cost a second copy of the whole body, and a damaged segment costs only itself. Decoded output (`Output::Init`/`Tracks`/`Samples`/`TrackSkipped`/`FragmentDamaged`) is unchanged.
- The origin derives its track set (and so `CODECS`, `RESOLUTION`, `FRAME-RATE`, `VIDEO-RANGE`) from the same streaming demux, fed the init alone.

### Added

- `client::{FailedFetch, FailureVerdict}`; `on_failure` takes `broadcast_net::failures::Failure`, shared with `dash-runtime` and tests for retry-then-skip at the caller's limit, the playlist give-up, two segments and two renditions counted independently, and a delivery resetting the count.
- `server::{HlsContinuation, OriginTail, ContinuationError, MAX_MEDIA_SEQUENCE_OFFSET}` and `HlsOriginConfig::with_continuation`: the media and discontinuity sequence a successor origin starts from (the previous origin's tail, never at or below an archive's numbers), moved out of multimux; an offset beyond `MAX_MEDIA_SEQUENCE_OFFSET` is a typed error instead of a clamp (#4441).
- `server::resource`: `ResourceFile::{parse_any_container, kind, instance_named}` with `ResourceKind` (the metric label), and the token-less `SegmentFile::legacy_name`, so an adapter classifies a request's cache class and metric kind from the owner's grammar (#4440).
- `server::SubtitleRenditionDecl::for_pages` (the `NAME`, `AUTOSELECT` and playlist URI of the renditions a program's teletext pages declare) and `playlist_uri`, with `SUBTITLE_PLAYLIST_PREFIX`/`SUBTITLE_PLAYLIST_EXTENSION`; multimux no longer derives them (#4445).
- `server::resource`: the dynamic resource filenames, parsed and built in one
  place — `ResourceFile::parse` (`Init`/`Segment`/`IFrameSegment`/`Part`, with
  the served track id), `InitFile`/`SegmentFile`/`PartFile` with their
  `parse`/`name` pairs, and the `INIT_`/`SEGMENT_`/`PART_` prefixes. The
  origin names and resolves every resource through them, so an adapter no
  longer spells the grammar.
- `HlsOrigin::stream_in_progress_segment`: the whole segment a `seg-…` request
  names when the origin answered `NotFound` for it, with
  `InProgressSegment::part_name` naming the parts a caller streams ahead of
  the close (both wire forms).
- `server::event`: `segment_event_boxes` and `present_segment`, the inband
  SCTE-35 `emsg` step — the resolved events of a segment spliced in after its
  `styp`, with `SplicedSegments` holding the presentations already produced.
  `SplicedSegments::new` takes the capacity its owner chose (a
  `NonZeroUsize`, honoured on every insert) rather than defaulting to this
  crate's own bound; there is no `Default` and no `SPLICED_SEGMENTS_KEPT`.
- The client reports the playlist defects it used to accept in silence:
  `broadcast_hls`'s parse diagnostics (`DanglingSegmentTags` as `Degraded` — the
  segment it would have described is lost — and `InvalidProgramDateTime` /
  `DateRangeWithoutStartDate` as `Informational`), each reported once per
  (kind, tag text) so a live reload of the same malformed tag is one report.
- A playlist delta that could not be merged into the held view is reported
  (`MetadataSkipped`) before the full reload it forces.
- A reload whose window jumps over Media Sequence Numbers is reported
  (`MediaUnitDropped`, naming the first lost number) — nothing requested those
  segments before.
- `HlsClientConfig::segment_duration_tolerance`: when a caller sets one, a
  segment whose demuxed media span disagrees with its `EXTINF` beyond it is
  reported (`MediaUnitDamaged`, with the track and media time). `None` (the
  default) never compares, so the library chooses no tolerance of its own.
- `HlsClient::skip_resource_due_to(id, SkipReason)`/`SkipReason` and the new
  `HlsClient::skip_resource` report: a segment or part the caller gives up on
  is published as `MediaUnitDropped` naming the reason (404, 410, timeout,
  unusable) and the Media Sequence Number.
- `Output::Damage(broadcast_core::damage::Damage)`: the one report of content
  the reader skipped, altered, resynchronised past or truncated, delivered in
  order with the outputs around it. Each degradation the MP4/TS reader only
  describes is converted to that report (coalesced by kind per resource, with
  the count kept by `FragmentDamaged`), and a report the reader publishes is
  forwarded verbatim. `HlsClientConfig::damage_policy` (with
  `with_damage_policy`) decides what a report means: `Report` for everything by
  default, or `Fail`, which stops the pull with `Error::Damage` carrying the
  same report.

### Tests

- The demux path is shown to allocate nothing near `init.len() + segment.len()` for a generated four-mebibyte media segment, and a segment with a damaged `moof` is pinned to cost only itself while the next one still demuxes under the same init.

---

Published from tag `hls-runtime-v0.17.0`.
