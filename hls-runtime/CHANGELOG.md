# Changelog

All notable changes to `hls-runtime` (formerly `ll-hls-runtime`) are
documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project adheres
to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]
### Added

- `ArrivalAnchor` and `HlsOriginConfig::with_arrival_anchor`: the origins of one programme's renditions that are given clones of one anchor date their segments from it, so the same instant of the timeline has the same `EXT-X-PROGRAM-DATE-TIME` in every rendition. An origin without one keeps an anchor of its own, as before (#5267).

### Fixed

- LL-HLS: `EXT-X-DISCONTINUITY` for the segment after a break stands in the first playlist that lists the segment before it closed, before the preload hint, and the open segment's `EXT-X-PROGRAM-DATE-TIME` has the time without media from its first part on. The tag came with the segment's first part, after its number was already hinted, and the date changed when the segment closed; hls.js 1.6 kept what it first saw and stopped (#5267).
- A segment without bytes (the time of a source dropout) is not served: its request is not found instead of an empty 200, and the parts the `Trunk` holds for it are not offered as `EXT-X-PART` under its `EXT-X-GAP` (RFC 8216bis section 4.4.4.7).
- A part without bytes (time without media inside a segment, as an audio rendition lists it while its sound is lost) is listed with `GAP=YES` and its request is not found (RFC 8216bis section 4.4.4.9); it was listed as a part with media and served as an empty 200 (#5310).
- Playlist Delta Update: a delta request is answered with the whole playlist, without `EXT-X-SKIP`, when no segment lies beyond the Skip Boundary (it was `SKIPPED-SEGMENTS=0`, which Apple's players refuse with -12642 "EXT-X-SKIP too close to live edge"). A segment is omitted when its end, not its start, is further from the end of the last segment than the boundary, so a segment that reaches into the boundary stays (RFC 8216bis section 6.2.5.1) (#5355).

### Changed

- The I-frame playlist stays when a segment after its first entry holds no picture (the time of a video gap that the segmenter cut without the video, or a segment without bytes): that segment is an entry with `EXT-X-GAP` and no byte range. A segment that has pictures but does not start with a key frame still takes the playlist away, as before (#5267).
- Tests only: the wall-clock complexity tests measure thread CPU time through `test_harness::growth::assert_linear` (a pair of sizes 16 times apart), or keep a generous hang guard, so a busy machine does not fail them.
- Documentation: the standards table says what of each standard can be used, whether that part is read or written, and what is still missing (#5269).

### Added

- `client::AudioChoice` (`AudioMode`, `AudioRendition`): the choice of a separate audio rendition from a `MasterSelection` (mode automatic or the host's, the preferred language, the active rendition). `AudioChoice::choose(&MasterSelection)` answers the rendition to play and its playlist URL when it has one of its own; `MasterSelection::audio_candidates()` and `chosen_variant()` answer the candidates and the variant itself. The choice moves here from `broadcast-client`'s HLS session (#5338).
- `client::HlsSession` over `HlsClient`: the HLS half of a pull host, owning one `HlsClient`. It takes what a host hands over (a body or a failure per fetch) and answers with `Request`s/`Request::Wait` to perform and with `Notice`s in the order things happened (`Error`, `Retry`, `Cancel(FetchId)`, `Progress`, `Output`). It holds the in-flight window and lanes of ordered resources (`window`, moved here from `broadcast-client`), delivery order, what follows a failed playlist, segment or key (retry, skip, give up, the AES-128 key 403 rule, init retry, the refused delta), and the bytes held for a resource whose turn has not come (`held_bytes`). `SessionLimits` (`for_profile`, `with_max_in_flight`, `with_max_failures`) bounds it. `HlsClient` keeps its API and its drivers (#5338).
- `SUPPLEMENTAL-CODECS` with the `cdm4` brand is announced for an AV1 HDR10+ track (`av01.../cdm4`) as for an HEVC one; the AV1 video range comes from the track's display colour, which the AV1 sequence header now fills (#5283).
- `ClientBounds::max_copy_lag` (`with_max_copy_lag`; 2 minutes on every profile): the most a cached copy of a live playlist may be behind (#5193).
- `ClientBounds::max_remembered_segments` (`with_max_remembered_segments`; 256 on Embedded and Device, 1024 on Server and Headend): most segments remembered after they left a live playlist, none for longer than `max_copy_lag` of media (#5222).
- `ClientBounds::max_older_list_targets` (`with_max_older_list_targets`; 2 on every profile): Target Durations without new media for which an old undated playlist is left alone (#5222).
- `ClientBounds::max_delta_refusals` (`with_max_delta_refusals`; 2 on every profile): playlist deltas refused in a row after which only full playlists are asked for (#5222).
- `HlsClient::on_playlist_at(bytes, now)`: `on_playlist` for a caller with a clock. Only then is an old copy of a playlist without dates left alone; without a clock it is played as before (#5222).
- `HlsClient::awaits(id)`: whether a Part or Segment was asked for and has not come, so that a host can drop the fetches an origin restart withdrew (#5222).

### Fixed

- The inband SCTE-35 `emsg` boxes of a served segment carry the event's media presentation time on the timeline of the segment's samples, in the carrying track's timescale (ANSI/SCTE 214-1:2024 §7.7.3(3), `private/specs-verified/scte/dash/scte-214-1-2024.md`; ISO/IEC 23009-1 §5.10.3.3.4): the segment's earliest presentation time — its `tfdt` plus the earliest of its samples' presentation times (decode time + composition offset) less the `tfdt`, read from the segment's own bytes — plus the event's distance from the segment's earliest presentation time on the source's 90 kHz clock (its `segment_start_time`). With B-frames the box was a picture's composition offset too early; after a jump, a gap left out, a reconnect or a non-zero PTS origin a player fired it at the wrong moment, or not at all. `segment_event_boxes_of` takes the segment's bytes for its track timing; a segment whose start is unknown gets no box (#5314).
- Origin: a date range whose span reaches into the window stays listed after the segment it was announced in leaves the window, until its range has ended before the window's start (RFC 8216bis §6.2.1). It was dropped with its segment, losing the rest of the range; a range with unknown duration (no `DURATION` or `END-DATE`, only a `PLANNED-DURATION`) never ends and so stays listed (#5294).
- Client: a segment under `EXT-X-GAP` is not requested (RFC 8216bis §6.3.3) and playback goes on with the next one; it was asked for, so a gap an origin announces cost failed requests and an error. A discontinuity it carries comes before the next segment (#5286).
- Client: a playlist that hints the next part and its map gets both asked for ahead; only the last of the two was (#5286).
- Origin: `RECENTLY-REMOVED-DATERANGES` of an `_HLS_skip=v2` answer lists the date ranges that left the playlist within `CAN-SKIP-UNTIL` seconds (RFC 8216bis §6.2.5.1). It listed the ones the update leaves out, which are still in the playlist, so a client that skips date ranges dropped ad markers that were still valid. The attribute is there, empty, when none left (#5286).
- An origin that renames all its segments every two to three Target Durations plays also when a segment takes that long to arrive (#5254). Each rename withdrew what was on its way, so nothing ever came: 216 samples in 300 s, now 10 510. Once a segment asked for again does not come before the next rename, answers by an older name are taken; one whose key or `EXT-X-MAP` changed is still fetched again, so a playlist that renames its keys or init segments as well gains nothing.
- `VIDEO-RANGE` follows the alternative transfer characteristics SEI message (H.265 D.3.38, H.264 D.2.32): a stream whose VUI names BT.2020 (14) and whose SEI prefers 18 is announced `HLG`; it was announced without a range (#5283).
- A playlist whose first request comes after the first segments have left the origin's ring begins without `EXT-X-DISCONTINUITY` (#5254): nothing precedes its first segment, and its Discontinuity Sequence Numbers now match those of a rendition that was asked for from the start (RFC 8216 §6.2.4). An origin that continues another's numbering still marks it, and so does one that has shown segments before the loss.
- An older copy of a live playlist without dates is left alone while newer media comes (#5222). Requests that alternated between two edges 7, 12 or 30 segments apart repeated 410, 405 and 387 segments in 240 s; now 3, 18 and 63. An encoder that pauses for 60 s or 200 s behind such edges repeats at most one window (was 135 and 450). A list is an old copy when every segment of it is remembered by number, URI without its query, duration and byte range, it does not start where the memory starts, it is as long as the list held, and it is at most `max_copy_lag` behind. Once no new media came for `max_older_list_targets`, an older list that moves on is played, so an origin that restarted, a failover or an edge that stays behind is joined at most one Target Duration later than before.
- A Low-Latency playlist that is not further than the last one is followed by a wait, also when older and newer lists alternate (#5222). Two edges of different age that answered blocking reloads at once were asked in a loop, up to 200 times a second.
- A segment that leaves the window while it is on its way keeps its key, so its answer is decrypted (#5222). It was read as damaged media, and with slow segments every one after it as well: playback stopped for good.
- A segment on its way when the origin restarts is fetched again when the new timeline names its number by another URI, byte range or key (#5222). The old answer was decrypted by the new key. Segments that waited for the same key as one that fails to decrypt are no longer left behind.
- An origin whose playlist deltas never apply, or are answered with an error page, is asked for full playlists only after `max_delta_refusals` in a row (#5222). Playback stopped for good when each delta was answered with a page of HTML.
- The open segment of a low-latency playlist has its `EXT-X-DISCONTINUITY` from its first part on (#5239). The tag appeared when the segment closed, in front of parts already listed without it.
- An older copy of a live playlist, a whole window behind and dated by `EXT-X-PROGRAM-DATE-TIME`, is never played however many reloads return it (#5193). The first one was skipped, but it then became the view the next was compared with, so a second one was delivered behind the media already played.
- An older copy of a live playlist that still overlaps the newest window is not played from its start: the segments before that window were requested a second time and delivered behind the media already played (#5193).
- An origin that restarts with an earlier date and lower Media Sequence Numbers is joined again with an `Output::Discontinuity` (#5193). It was played from its second reload with no discontinuity. It is told from an older copy by its dates and durations: the time between the two windows is not the media time of the segments missing between them, and the playlist has moved on by three segments.
- Older playlists are waited out for at most `ClientBounds::max_copy_lag`, by the waits between the reloads and whatever they say; then the client joins them with an `Output::Discontinuity` (#5193). A segment without a date takes it from the nearest dated one.

## [0.18.2] - 2026-12-19
### Changed

- The server engine's segment probe demuxes with `UnitLossPolicy::DeliverFlagged` (#5053): a damaged TS unit in a pulled segment is delivered flagged, the live default.

## [0.18.1] - 2026-12-17
### Changed

- Pruning live map URLs uses a source-id set instead of pairwise handle comparisons, and map lookup falls back to the canonical value index for handles created outside the current playlist read (preload hints). Canonical map keys are length-prefixed and record quoted/bare attributes, so distinct maps cannot collide (#4938, #4957).
- Each distinct `EXT-X-MAP` handle is interned once per reload by canonical value and its resolved URL cached, so map lookup, validation and pruning do not re-read or re-parse large URIs per segment (#4938, #4957).
- HLS key resolution follows `broadcast_hls::SharedKey`, so a large `EXT-X-KEY` URI or `KEYFORMAT` is held once rather than once per segment (#4938).
- Playlist map handling compares shared handles by source before falling back to value comparison and resolves a repeated initialization-section URI once per playlist, so a large `EXT-X-MAP` costs one comparison and one URL parse per reload (#4938).
- Playlist handling builds on `broadcast_hls::SharedMap`, so a large `EXT-X-MAP` is held once rather than once per segment (#4938).

### Fixed

- `HlsOrigin::set_part_target` keeps the largest `PART-TARGET` ever announced instead of replacing it, so a source reconnect probing a shorter target cannot shrink `EXT-X-PART-INF:PART-TARGET` mid-playlist (#4992).

### Documentation

- README, rustdoc and examples use the `for_profile` preset as it is instead of overriding a bound with `NonZero*::MAX`.

## [0.18.0] - 2026-12-08
### Changed

- Technically breaking: `ClientBounds` is `#[non_exhaustive]`. Build it with `for_profile(profile)` and the `with_*` setters (now `const fn` where the body allows) instead of a struct literal, so a field added later takes its preset value instead of breaking the caller.
- Technically breaking: `client::HlsClientConfig::new(playlist_url, ts_demux, limits, bounds, isobmff_limits)` no longer takes the output bound: `client::ClientBounds::max_queued_output_bytes` holds it, with a profile preset (64 MiB Embedded and Device, 256 MiB Server, 512 MiB Headend); `HlsClientConfig::with_max_queued_output_bytes` still sets it. `server::HlsOriginConfig::new` is crate-private: use `HlsOriginConfig::for_profile` and the new `with_max_cached_renders`, `with_init_history`, `with_max_frame_rate_millihertz`, `with_isobmff_limits` and `with_ts_probe`. The classic-TS frame-rate probe starts from the config's `ts_probe` (the profile's `TsDemuxLimits`) instead of a fixed preset.

## [0.17.1] - 2026-12-05

### Added

- `ClientBounds::for_profile` and `HlsOriginConfig::for_profile` size the client and origin limits for the four deployment profiles; a per-field `with_*` setter replaces any preset number. The frame-rate ceiling is 300 Hz in every profile and Headend uses 16 cached renders with 8 init generations (#4766).
- `process_unique_instance()` (feature `std`): a non-zero `HlsOriginConfig` instance token that differs on every call and on every process start, so a caller no longer hand-rolls one. It is the only place the crate reads a clock; the engines stay sans-IO and a caller wanting determinism still passes its own value (#4769).

### Changed

- Copied `nz` and `timescale` test helpers now use `test_harness::values`; the `one_test_helper_home` guard pins the one home (#4794).
- The duplicate `MEDIA_UNIT_MAX_BYTES` is deleted; pending media caps name `broadcast_core::units::UNIT_BYTES_4K` (#4809).
- `ClientBounds::for_profile` sets `max_pending_keyed_bytes` and `max_pending_demux_bytes` (a body over either is refused) to 64 MiB, and `max_init_bytes` to 16 MiB, on every profile, so a 4K segment is accepted on Embedded too. Counts, capacities and retention still scale with the profile (#4766).
- Embedded preset values are measured where the harness exercises them and reasoned elsewhere; see `docs/presets/EMBEDDED-MEASUREMENTS.md` (#4834).
- Technically breaking: `ClientBounds::max_playlist_failures` is a `broadcast_net::backoff::RetryLimit` instead of a `u32`: `RetryLimit::Forever` replaces the `u32::MAX` that meant retry forever, and `RetryLimit::AtMost(n)` replaces a count `n` (a count of `0` becomes `AtMost(1)`, which gives up on the same first failure) (#4775).

### Fixed

- The origin clock anchor is left unset when a segment's timeline position does not fit in 90 kHz media-time ticks, instead of silently saturating to the tick sentinel (#4774).

## [0.17.0] - 2026-12-04
### Fixed

- Skipping an in-flight segment with `skip_resource_due_to` now closes its fetch slot, so an on-demand playlist whose segment was skipped after its retry budget emits `Output::EndOfStream` once the other segments are delivered.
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

## [0.16.0] - 2026-11-22
### Breaking

- Builds against new caret epochs of workspace siblings (`broadcast-common` 13 -> 14, `broadcast-hls` 0.8 -> 0.9, `container-probe` 0.5 -> 0.6, `media-plane` 0.13 -> 0.14, `mpeg-ts` 0.9 -> 0.10, `timed-metadata` 0.11 -> 0.12, `transmux` 0.32 -> 0.33). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2) whatever its own API diff, so this release is a major-class bump; consumers must resolve a single copy of each at the jiff 1.0 epoch, and the `InstreamId`/`MediaSequence`/`PartIndex` values this crate exposes are the 0.9 ones.

### Fixed

- `HlsClient::on_key` keeps decrypting the segments queued behind a key when the encrypted init waiting on that key fails to decrypt or is not an init: the init's error is still returned, but the segments wait for the refetched init instead of being stranded, so a VOD session plays and ends after `retry_init` rather than stalling (#3951).

### Tests

- The client's part-gap skipping (closed and open segments), its init-slot identity across a reload (a re-signed map URL is adopted, a ready init is not refetched for a new segment), the second delivery of one key id is refused, an abandoned key no longer drops the other pending actions, a damaged `moof` is reported as `FragmentDamaged`, a map's implicit AES-128 IV is its first segment's number, and the `SkipDirective`/`PlaylistRequest`/`TsDemuxState` debug and label surfaces are asserted (audit 22 findings 58 and 59, #3026, #3027).
- The origin's live-edge and state accessors are asserted against a real `Trunk` — `current_live_edge` (open segment, last part, after a close), `render_epoch` advancing once per setter, the init-generation boundary, the media/discontinuity offsets, the part-target override and the sibling hold-back, the audio sibling's window bandwidth/codecs/channels, the audio-description role, `set_subtitle_renditions`, and arrival PDT from a non-zero timeline position (audit 22 finding 56, #3024).
- Dolby Vision is pinned on real profile-5, 8.1 and 8.4 fixtures (`CODECS="dvh1…"`, `SUPPLEMENTAL-CODECS="…/db1p"`/`"…/db4h"`, `VIDEO-RANGE`), a non-single-layer and an AVC-profile record are not signalled, an HDR10+ brand needs its flag, a nested rendition-report URI is relative, an absolute path climbs correctly, a foreign instance token is `NotFound`, the HEVC coded size drives `RESOLUTION`, the measured fMP4 frame rate is reported and a slower track listed last does not replace the maximum; `playlist_reload_timeout` is 3x the Target Duration with the floor (audit 22 finding 57, #3025).
- The origin's Media Playlist fields are asserted directly — `EXT-X-GAP` on a byte-less segment, `EXT-X-DISCONTINUITY` in the media and I-frame playlists, the I-frame playlist's LL block (`HOLD-BACK` = 3x and `CAN-SKIP-UNTIL` = 6x the Target Duration), `EXT-X-RENDITION-REPORT` for each other sibling (never the origin itself), the Skip Boundary omitting exactly one segment, and a `_HLS_skip=v2` daterange on the first *kept* segment; the Advance Part Limit and the I-frame future-MSN bound are pinned at their inclusive edge (audit 22 finding 55, #3023).
- The resource-body, keyed-ciphertext and init-buffering caps are pinned at their inclusive edge (a body of exactly the cap is accepted, one byte more dropped with the observed id), the oldest-not-newest drop order and the init-slot eviction preference are asserted, and the outstanding-fetch counter is checked against the requests it counted (audit 21 finding 54, #2949).
- `endlist_seen`/`target_duration_secs`/`ensure_playlist_reload`/`set_playlist_base` are asserted against a scripted playlist, `choose_variant` honours a variant exactly at `max_bandwidth`, a `TYPE=MAP` preload hint prefetches its init and a part hint keeps its byte range, a media-sequence regression restarts exactly once, a wholly older window is skipped, the continuity signals and the delta merge each have one test, and the TS routing's dropped-track report and silent-PID release are pinned on the real TS-HLS fixture with its PMT rewritten (audit 21 finding 55, #2950).

## [0.15.0] - 2026-11-17
### Added
- `client::Error::PlaylistTooLarge`: a playlist over a `broadcast_hls::limits::Limits` bound is a distinct, non-retryable error rather than a generic `PlaylistParse`, so a caller never re-fetches the same over-limit response (audit 20 finding 41, #2852).
- `HlsClientConfig::limits` (a `broadcast_hls::limits::Limits`, default 4 MiB playlist, 1 000 000 segments, 64 MiB resource body) and `HlsClientConfig::with_limits`; `on_playlist` parses through `parse_with` and `on_resource` refuses a body over `max_segment_bytes` with `Error::ResourceTooLarge` (audit 20 finding 41, #2852).
- `client::Error::UnresolvableReferences { count }`: the `next_error` queue is capped at 256 reports and coalesces the excess into one counted error, so a playlist naming many bad references cannot grow the queue without bound when the host does not drain it (audit 20 finding 33, #2844).
- `client::Error::UnsupportedDefine`: a playlist declaring `EXT-X-DEFINE` variables (RFC 8216bis §4.4.2.3) is refused rather than fetched with `{$name}` left literally in the URI, which produced wrong requests and 404 storms (audit 20 finding 19, #2830).

### Changed
- Test-only: `MAX_CACHED_RENDERS`, `FUTURE_PART_SEGMENT_BOUND`, `ABUSE_MSN_FUTURE_BOUND` (Media and I-frame playlists) and `MAX_RELOAD_WAIT_MS` each have an over-limit test that fails if the bound is removed (audit 20 finding 52, #2863).
- BREAKING: `server::master_playlist_m3u8` returns `Result<String, broadcast_hls::Error>` and renders through `broadcast_hls::MasterPlaylist`, so a caller-supplied media-playlist name carrying a newline or `"` is refused instead of injecting playlist lines (audit 20 finding 31, #2842). Migration: `?`/`expect` the result; the rendered text is unchanged for a valid name.
- Client: a fragment's track specs are compared with `TrackSpec`'s `PartialEq` instead of formatting and comparing two `Debug` strings per fragment, so the per-fragment cost no longer scales with the codec-config size (audit 20 finding 50, #2861).

### Fixed
- Client: every segment, part, map, key and variant URI is resolved through `broadcast_common::url_ref::resolve_http`, so a reference to `file:`/`ftp:`/`data:` or any other non-web scheme is refused (as `UnresolvableReference`) instead of requested, and an `https` stream refuses an `http` key/map/segment URI rather than downgrading the fetch (audit 20 finding 42, #2853).
- Client: Part/Segment bodies held until their init segment is ready are capped at `MAX_PENDING_DEMUX_BYTES` (64 MiB), dropping the oldest with `Error::PendingDemuxOverflow`, and `prune` drops them below the window. A playlist whose `EXT-X-MAP` never becomes ready while media keeps arriving can no longer grow the queue for the life of the pull (audit 20 finding 3, #2814).
- Client: `prune_inits` drops a non-`Ready` init slot that neither a segment nor the current playlist's maps refer to, and the slot map is capped at `MAX_INIT_SLOTS` (64), so a playlist naming a new failing `EXT-X-MAP` on every reload can no longer grow the map without bound or slow the per-map scan (audit 20 finding 4, #2815).
- Client: an `EXT-X-MEDIA-SEQUENCE` that overflows `u64` is rejected before any client state is mutated, so one hostile reload can no longer move the high-water mark to `u64::MAX` and drop every key, wedging the session for every later playlist (audit 20 finding 18, #2829).

## [0.14.0] - 2026-11-15
### Changed
- BREAKING: `client::VariantInfo::url: String` is `uri: Option<url::Url>`: the absolute URL the manifest declares (`Some` for an HLS master's media playlist or a DASH Representation's Initialization Segment), and `None` for a protocol whose variant has none of its own (Smooth, whose fragments live under the manifest's URL). No empty string stands in for "no URI". `client::VariantInfo::new` takes the `Option<url::Url>`, and `HlsClient::select_variant` reads the stored URL instead of re-resolving text. Also `bandwidth: u32` is `bandwidth: u64`, so a DASH `@bandwidth` above the `u32` range is carried as parsed rather than saturated to `u32::MAX`. Migration: read `v.uri` as an `Option<&Url>` (`v.uri.as_ref().map(Url::as_str)` for the text), pass `Some(url)`/`None` to `VariantInfo::new`, and compare or collect `v.bandwidth` as a `u64` (`u64::from(..)` where a `u32` is wanted) (#2702).
- BREAKING: `server::ClosedSegment::start` is a `timed_metadata::MediaTime` (was `start_ns: u64`) and `ClosedSegment::new` takes one, so a closed segment's position travels with the timebase the `Trunk` assigned it (#2693).
- BREAKING: `server::ClosedSegment::duration_secs: f64` is `duration: core::time::Duration` (the `Trunk`'s own segment duration, carried with no float round-trip), and `ClosedSegment::new` takes a `Duration`. Migration: read `segment.duration.as_secs_f64()` where a seconds value is wanted (#2713).
- BREAKING: `HlsOriginConfig::new`'s target duration is a `core::time::Duration` (was `target_duration_secs: f64`), the crate-wide span type; a zero target is still `HlsOriginBuildError::InvalidTargetDuration`, and a non-finite or negative value is now unrepresentable rather than a build error. The rendered `EXT-X-TARGETDURATION` is unchanged (rounded up to whole seconds at the encode edge). Migration: `HlsOriginConfig::new(trunk, 4.0, w, 8)` becomes `HlsOriginConfig::new(trunk, Duration::from_secs(4), w, 8)` (#2731).
- BREAKING: HLS sequence numbers are typed end to end. `client::ResourceId::Part { msn, part }` and `ResourceId::Segment { msn }` carry a `broadcast_hls::MediaSequence` and a `broadcast_hls::PartIndex` (was `u64`), `client::BlockingReload` too, and `Error::MediaSequenceOverflow`/`Error::DeltaNotMergeable` carry a `MediaSequence`; `HlsOrigin::current_live_edge` returns `(MediaSequence, Option<PartIndex>)` and `HlsOrigin::next_media_sequence` a `MediaSequence`. `Debug` still renders the bare numbers, so a log line and the client golden are unchanged. The server's wire query (`BlockingQuery::hls_msn: Option<u64>`, `hls_part: Option<u32>`) stays numeric — parsing the query is the adapter's job. Migration: wrap a literal with `MediaSequence::new(..)`/`PartIndex::new(..)`, read a number back with `.value()` (#2699).
- `serde` implies `broadcast-hls/serde`, so the sequence numbers serde-encode as the bare numbers the fields used to be.
- BREAKING: `HlsClientConfig::new(url)` takes a `url::Url` (not `impl Into<String>`), `HlsClientConfig::playlist_url`/`playlist_base` are `url::Url`, and every `Action` URL is a `url::Url`; `Action::FetchPlaylist` carries a `PlaylistRequest { url, blocking, skip }` (`PlaylistRequest::request_url()` returns the query-augmented `Url`); `HlsClient::set_playlist_base` is removed (use `HlsClientConfig::with_playlist_base`) (#2655, #2661).
- BREAKING: `Action::FetchResource::byte_range` is `Option<broadcast_common::range::ByteSpan>` (offset + non-zero length) instead of `Option<(u64, u64)>` (#2655).
- BREAKING: `HlsOriginBuilder` and `HlsOrigin::builder` are replaced by `HlsOriginConfig` and `HlsOrigin::new` (the `SmoothOrigin` shape): the required `target_duration_secs` and `window_segments` are `HlsOriginConfig::new(trunk, target_duration_secs, window_segments, 8)` arguments, the optional settings stay `with_*`, and `HlsOrigin::new(config)` builds it. `HlsOriginBuildError::MissingTargetDurationSecs`/`MissingWindowSegments` are gone (the required values cannot be missing). Migration: `HlsOrigin::builder(trunk).with_target_duration_secs(t).with_window_segments(w)…build()` becomes `HlsOrigin::new(HlsOriginConfig::new(trunk, t, w, 8)… )` (#2661).
- BREAKING: `client::VariantPolicy`, `client::VariantInfo` and `client::RenditionInfo` are now `#[non_exhaustive]`; build them with `Default::default()`/`VariantInfo::new`/`RenditionInfo::new` + `with_*` instead of struct literals (#2664).
- `PART-TARGET`, `PART-HOLD-BACK`, every `EXTINF`/part `DURATION` and the closed-segment duration come from `DecimalSeconds::from_duration`/`from_duration_scaled` instead of a fallible construction whose invariant the caller had to prove with an `expect`; an origin no longer has a panicking path in its playlist rendering. The window keeps each segment's `Duration` and halves it once, for rendering, rather than storing rounded seconds.
- BREAKING: `HlsOriginBuilder::with_low_latency` takes the part target as a `Duration` instead of milliseconds (`with_low_latency(Duration::from_millis(500))`), and `HlsOrigin::set_part_target_ms(u32)` is `HlsOrigin::set_part_target(Duration)`: the origin keeps the target as a `Duration` and renders `PART-TARGET`/`PART-HOLD-BACK` from it. A zero target is still `HlsOriginBuildError::ZeroPartTarget`.
- BREAKING: the non-blocking-reload hint is `Action::Wait(Duration)` instead of `Action::WaitMs(u64)`, so every span in the API is one type.
- BREAKING: `HlsClient::poll_timeout` takes and returns `broadcast_common::stage::Timestamp` instead of `std::time::Instant`, so the client is driven from the same caller-supplied clock as `broadcast-client`'s sources (and from a recorded clock in a test); it is no longer `std`-only.

### Removed
- Removed the unused `axum` dev-dependency.

## [0.13.0] - 2026-11-14
### Removed
- BREAKING: `server::Container` moved to `transmux::Container` (same variants and methods, `segment_extension` now public); `HlsOriginBuilder` and the origin take and report that type (issue #2554).
- BREAKING: `client::tokio_client` (`TokioClient`, `TokioClientConfig`, `TokioClientStats`, `TokioError`) and the `tokio` client feature, plus its tests and its now-unused `tokio`, `reqwest`, `broadcast-auth`, `backon`, `headers` and `tokio-util` dependencies. It carried its own copies of the retry, digest and body-cap policy, reachable only from tests; the IO belongs with the crate that drives the engine. Drive the sans-IO `HlsClient` core instead (`poll` out, `on_playlist`/`on_resource` in), as `multimux`'s HLS pull and `multimux/tests/golden_gate.rs`/`glass_to_glass.rs` do.
- BREAKING: `server::bcp47_language` (moved to `broadcast_common::lang::bcp47_language`, feature `lang`).

### Changed
- The client's RFC 3339 tests exercise `broadcast_hls::ProgramDateTime::parse`, the parser the client actually uses, instead of a test-only `jiff::Timestamp` copy that rejected the zone-less and whitespace-padded values the production parser accepts (the test-only parser is gone) (#2591).
- BREAKING: `HlsClient::new(url)` takes a `client::HlsClientConfig` (`HlsClientConfig::new(url).with_variant_policy(..).with_playlist_base(..)`), and `HlsClient::set_variant_policy` is removed in favour of the config's `variant_policy` (`set_playlist_base` stays: a redirect changes the base mid-stream) (#2514).
- BREAKING: every `HlsOriginBuilder` setter is named `with_*` (`with_target_duration_secs`, `with_window_segments`, `with_container`, `with_low_latency`, `with_hold_cold_playlist`, `with_media_sequence_offset`, `with_discontinuity_sequence`, `with_instance`, `with_program_date_time_arrival`, `with_declared_bandwidth_bps`, `with_audio_renditions`, `with_audio_sibling_origins`, `with_subtitle_renditions`, `with_subtitle_sibling_origins`, `with_playlist_uri`, `with_rendition_siblings`, `with_closed_captions_none`, `with_closed_caption_overrides`), matching `TrunkConfig`, `IngestConfig` and the other engine configs (#2514).
- URL-reference resolution now uses the shared guarded resolver in `broadcast-common::url_ref` (control characters rejected before joining) (issue #2458).
- The classic TS-segment detection reads the sync byte from `mpeg_ts::ts::TS_SYNC_BYTE` instead of declaring its own copy; the crate now depends on `mpeg-ts` (c6 C6-07).
- BREAKING (behaviour): a Media Playlist request (primary, audio, subtitle and I-frame) without `_HLS_msn`/`_HLS_part` made before the playlist holds a closed segment is answered `EgressResponse::Await` until the first segment closes, then with the playlist, and `NotFound` once the caller's `AwaitPolicy` expires (the adapter's 503, RFC 8216bis section 6.2.5.2). Clients that ignore Partial Segments (ffmpeg, VLC) cannot open a playlist with no `EXTINF` and do not retry (#1754). `hold_cold_playlist(false)` restores the previous immediate answer; `_HLS_msn`/`_HLS_part` requests are unchanged.

### Added
- `HlsOrigin` caches each rendered media and I-frame playlist per state stamp (the trunk's publish counter, the origin's setter epoch, the drained head, and the same for rendition siblings): concurrent requests share one render instead of each re-rendering (#2526). `HlsOrigin::render_epoch` exposes the setter epoch.
- `HlsOrigin` implements `ServedEgress::is_warm`/`prepare`: the I-frame and bitrate byte scans of a newly published segment run in `prepare`, which a host calls on a blocking thread, so no async worker waits on the drain gate.
- `BLOCKING_RELOAD_TARGET_DURATIONS`, `BLOCKING_RELOAD_TIMEOUT` and `playlist_reload_timeout` moved here from `multimux` (RFC 8216bis §6.2.5.2).
- `HlsOrigin::set_init_from`: `set_init` for a caller that names the first segment cut against the new init, for segments closed but not yet published.
- `HlsOriginBuilder::with_discontinuity_sequence(u64)` and `HlsOrigin::discontinuity_sequence_after()`: an origin that replaces another starts its `EXT-X-DISCONTINUITY-SEQUENCE` where the previous one ended.
- `HlsOriginBuilder::with_hold_cold_playlist(bool)` and `HOLD_COLD_PLAYLIST_DEFAULT` (`true`).
- `HlsOrigin::init_generation_for(seq)` and `HlsOrigin::current_init_generation()`: the init-segment generation a segment was cut against and the current one, so a DASH Period can reference the init it was cut under (#2446).

### Fixed
- Client: a failed omitted-offset `EXT-X-BYTERANGE` segment or part is re-requested with its own range, not one continued from a cursor the first request advanced; a restart clears the stored ranges.
- Client: a discontinuity revealed when a segment closes after all its parts were delivered is signalled late instead of dropped.
- Client: a part whose fetch failed is re-requested when its segment closes without listing parts, and the segment is not marked delivered until every requested part is.
- Client: a variant switch emits one `Discontinuity`, not two (the media-sequence high-water mark is reset with the restart).
- Client: a skipped segment is skipped once; reloading the playlist no longer rewinds the byte-range cursor of later omitted-offset segments.
- Origin: a blocking reload for an existing part of the just-closed segment is answered instead of parked.
- Origin: a segment keeps its `EXT-X-PROGRAM-DATE-TIME` when the playlist window holds more segments than the trunk's `event_capacity`. The start the writer reported is read when the segment drains into the window (the window's own bound), not from `Trunk::segment_start_time` at render time, whose boundary table is bounded by `event_capacity`; older segments lost their date time (or fell back to the arrival clock, if configured).
- Origin: the open segment is found when the segmenter's first segment is numbered above 1.
- Origin: a bare `_HLS_msn` reload (media and I-frame playlists) is satisfied from the rendered window, so a playlist answered as satisfied lists that segment.

### Tests
- Client: after a genuine restart the media-sequence high-water mark is the new numbering's, so a later forward jump with no overlap and no `PROGRAM-DATE-TIME` is not read as a second restart (pinned; the stale mark was cleared by the variant-switch fix).

### Dependencies
- Sibling dependencies move to new caret epochs: `broadcast-common` 11 -> 12, `broadcast-hls` 0.6 -> 0.7, `container-probe` 0.3 -> 0.4, `media-plane` 0.10 -> 0.11, `timed-metadata` 0.9 -> 0.10, `transmux` 0.30 -> 0.31.
- New sibling dependencies: `mpeg-ts` 0.8.

## [0.12.0] - 2026-11-07
### Changed
- Error enums derive `Clone`, `PartialEq` and `Eq` wherever every field allows it (c6 C6-14).
- `server::engine` calls `transmux::CodecConfig::is_video` instead of a private copy of its variant list (c4 D2).
- `server::Generation` is now `media_plane::ids::Generation` re-exported at the same path; the private copy of the `id_newtype!` macro is gone (c2 L5).
### Removed
- BREAKING: `client::Error::UriResolve` (never constructed: URI resolution falls back to the unresolved URI, documented on `resolve`) (c2 TH3).
- BREAKING: Unused `TokioClientConfig::with_connect_timeout`/`with_max_body_bytes` and `ClosedSegment::with_init_generation` (c2 TH1).
### Dependencies
- Sibling crates move to a new epoch in this release wave: `broadcast-common` 10 -> 11, `broadcast-hls` 0.5 -> 0.6, `container-probe` 0.2 -> 0.3, `media-plane` 0.9 -> 0.10, `timed-metadata` 0.8 -> 0.9, `transmux` 0.29 -> 0.30. The `Cargo.toml` requirements name the new versions; no other manifest change.

## [0.11.0] - 2026-11-03
### Added
- `HlsOrigin::published_target_duration()`: the `EXT-X-TARGETDURATION` the origin's Media Playlists carry (frozen value once published, otherwise the largest of its own, its longest segment and its siblings'), so an adapter can bound a blocking reload by three Target Durations (RFC 8216bis section 6.2.5.2, issue #1651).
- `HlsOrigin::set_declared_closed_caption_languages` hands the BCP 47 language the stream declares for each caption stream to the master playlist; a `CLOSED-CAPTIONS` rendition takes it as `LANGUAGE` unless a `ClosedCaptionDecl` names one, and carries none when the stream declares none (issue #1428, Apple authoring spec 4.4).
- `HlsOrigin::set_detected_closed_captions(Vec::new())` now means the video was scanned and carries no captions: the master playlist states `CLOSED-CAPTIONS=NONE` on every `EXT-X-STREAM-INF` (RFC 8216bis section 4.4.6.2). Until the first call the master claims nothing, as before; a later non-empty call replaces `NONE` with the caption group (issue #1428).
- `client::choose_variant(&[VariantInfo], &VariantPolicy) -> usize`, the variant-selection rule the client applies to a master playlist, made public so another adaptive source (the Smooth Streaming source of `broadcast-client`) picks a quality level by the same policy (issue #1460).

### Changed
- Builds against `transmux` 0.29 (was 0.28) and `media-plane` 0.9 (was 0.8); no functional change beyond the additions above.

## [0.10.0] - 2026-11-01

### Changed (BREAKING: epoch)
- Builds against new caret epochs of workspace siblings (`broadcast-hls` 0.4 -> 0.5, `transmux` 0.27 -> 0.28, `timed-metadata` 0.7 -> 0.8, `media-plane` 0.7 -> 0.8, `container-probe` 0.2 -> 0.2.1 (minimum: segment-structure checks moved here)). A caret-epoch change is major-class for a 0.x crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` section 2), whatever its own API diff, so this release is a minor bump; consumers must resolve a single copy of each of those crates.
### Breaking
- Removed the `HlsSkip`/`HlsSkipDirective`/`SkipValue` type aliases and `HlsOrigin::priority`/`urgency_for` methods; use `SkipDirective` and `HlsOrigin::http_priority` instead. `HttpPriority` now keeps a single `SEGMENT` constant for parts and segments.
- A response the core rejects no longer ends the session: it is counted in `TokioClientStats::rejected_responses`, exposed as `TokioClient::last_rejection()` and retried with backoff; sixteen rounds in a row without output end it. New `TokioClientConfig::max_body_bytes` (default 256 MiB, `with_max_body_bytes`) bounds every body; `TokioError::BodyTooLarge` (not retried). **Breaking for struct-literal construction:** `TokioClientConfig` and `TokioClientStats` gained a field.
- `HlsOriginBuilder::declared_bandwidth_bps(u64)` — operator-declared peak bitrate used as a floor for the master playlist `BANDWIDTH` before any segment with a measurable duration exists (and afterwards); validated `> 0` and `<= u32::MAX` at build (`HlsOriginBuildError::InvalidDeclaredBandwidth`). `HlsOrigin::master_playlist` now returns `HlsMasterError::BandwidthUnknown` when neither a measured segment nor a declared value is available instead of advertising a 5 Mb/s placeholder. `master_playlist_m3u8` now takes `bandwidth_bps: u32`.
- `PLACEHOLDER_BANDWIDTH_BPS` constant.

### Added
- `FRAME-RATE` on every video variant of an fMP4 origin whose SPS carries no VUI timing (Apple HLS authoring spec item 9.15): measured from the drained segments as video samples over summed `trun` duration, in the video track's timescale. A VUI-signalled rate still wins.
- Dolby Vision multivariant signalling (issue #1428): a single-layer HEVC Dolby Vision track gets `CODECS` plus `SUPPLEMENTAL-CODECS` and `VIDEO-RANGE` per the Apple HLS authoring spec: profile 8.1 `hvc1...` + `dvh1.08.LL/db1p` + PQ, profile 8.4 `hvc1...` + `dvh1.08.LL/db4h` + HLG, profile 5 `dvh1.05.LL` + PQ. Other compatibility ids are not signalled.
- HDR10+ multivariant signalling (issue #1428): an HEVC PQ track whose `TrackSpec::hdr10plus` is set gets `SUPPLEMENTAL-CODECS="<codec>/cdm4"` next to `VIDEO-RANGE=PQ`. Apple prints the `cdm4` brand only for AV1; the HEVC form is an inference from the same rule. A Dolby Vision track keeps its own `SUPPLEMENTAL-CODECS`. The flag survives `set_init` re-deriving specs from the init segment.
- `HlsOrigin::set_part_target_ms` raises one origin's `EXT-X-PART-INF` `PART-TARGET` above the configured value, for a rendition whose frames do not divide it (an audio rendition needs a whole number of frames). `PART-HOLD-BACK` on every playlist of a presentation is now three times the largest `PART-TARGET` among the origin and its rendition siblings, so `EXT-X-SERVER-CONTROL` stays identical across playlists (RFC 8216bis sections 4.4.3.8 and 6.2.4; issue #1603).
- A low-latency `Container::WebVtt` origin now serves Partial Segments like the other containers (issue #1592): its media playlist renders `EXT-X-PART-INF`, `EXT-X-PART` and `EXT-X-PRELOAD-HINT`, `part-*.vtt` resources resolve and wait for a part that is about to be published, and a blocking reload with `_HLS_msn` and `_HLS_part` waits for the requested part exactly as it does for fMP4. This replaces the interim behaviour that rendered `EXT-X-PART-INF` without parts and mapped `_HLS_part` to part 0 of the next segment.
- `HlsOrigin::set_subtitle_renditions` replaces the declared WebVTT subtitle renditions after construction, for a host that learns them from the stream (issue #1428); validated like the builder's, previous declarations kept on error.
- WebVTT subtitle renditions (issue #1428): `Container::WebVtt` serves `.vtt` segments with no `EXT-X-MAP`; with `low_latency` it also serves Partial Segments (see the #1592 entry), `EXT-X-SERVER-CONTROL` and rendition reports (RFC 8216bis Appendix B.1). `SubtitleRenditionDecl` + `HlsOriginBuilder::subtitle_renditions` add one `EXT-X-MEDIA TYPE=SUBTITLES` per declaration in group `SUBTITLES_GROUP_ID` (`"subs"`), set `SUBTITLES="subs"` on every `EXT-X-STREAM-INF` and append `wvtt` to a known `CODECS` (Apple authoring 5.10). `hearing_impaired` emits the Apple 4.5 `CHARACTERISTICS` and forces `AUTOSELECT=YES` (4.6); `forced` emits `FORCED=YES` and forces `AUTOSELECT=YES` (5.11); `LANGUAGE` is required (4.7). `validate_subtitle_renditions` and new `HlsOriginBuildError` variants reject empty name/language/uri, duplicate NAME or URI, `DEFAULT=YES` without `AUTOSELECT=YES` and more than one `DEFAULT=YES`. `HlsOriginBuilder::subtitle_sibling_origins` checks each sibling is a WebVtt origin with the primary's `EXT-X-TARGETDURATION` (Apple 5.6). Without declarations the master is unchanged.
- `Container` gained the `WebVtt` variant. `Container` is `#[non_exhaustive]`, so this is not a breaking change for downstream matches.
- Closed-caption signalling (issue #1428): `HlsOrigin::set_detected_closed_captions` records the caption streams the video carries; the master playlist then lists one `EXT-X-MEDIA TYPE=CLOSED-CAPTIONS` per stream in group `CLOSED_CAPTIONS_GROUP_ID` (`"cc"`, `NAME` = the `INSTREAM-ID`, no `URI`, `DEFAULT=NO`, `AUTOSELECT=NO`) and every `EXT-X-STREAM-INF` carries `CLOSED-CAPTIONS="cc"`, replacing `NONE` when `closed_captions_none` is set. Until a stream is recorded the master is unchanged. `ClosedCaptionDecl` + `HlsOriginBuilder::closed_caption_overrides` set `NAME`/`LANGUAGE` per `INSTREAM-ID` (validated by `validate_closed_caption_overrides`; new `HlsOriginBuildError::{InvalidClosedCaptionInstreamId, DuplicateClosedCaptionInstreamId}`). `LANGUAGE` is omitted unless configured: the bitstream has none and Apple's `mediastreamvalidator` flags a placeholder `und`.
- Split-audio rendition reports (issue #1428 slice 4): every LL media playlist of a split route now emits one `#EXT-X-RENDITION-REPORT` per other rendition (video and each audio), with `LAST-MSN`/`LAST-PART` snapshotted from that sibling's own live edge at render time. The I-frame playlist keeps its existing media report and gains the audio siblings' reports. Non-split routes render byte-identically.
- Split-audio multivariant playlists (issue #1428 slice 3): `HlsOriginBuilder::audio_sibling_origins` folds the sibling audio origins into the primary origin's master. Each audio group's `EXT-X-STREAM-INF` carries `CODECS` = video codec plus the group's distinct audio codecs (RFC 6381 strings from the tracks' `TrackSpec`), `BANDWIDTH` = video peak plus the group's largest audio peak, and `AVERAGE-BANDWIDTH` likewise over averages (Apple authoring items 9.13/9.14). `declared_bandwidth_bps` floors the video part only. `LANGUAGE` (BCP 47 language tag derived from the PMT ISO 639-2 code via
`bcp47_language`, mapping ISO 639-2/B and 639-2/T to ISO 639-1 when one
exists), `NAME` (unique within the group, ` (AD)` suffix for audio description), `CHARACTERISTICS` (`public.accessibility.describes-video` for audio description) and `CHANNELS` are derived from `TrackSpec::audio_metadata()` and the codec config when the declaration leaves them empty; declared values always win. `validate_audio_renditions_relaxed` accepts such declarations. Routes without siblings render byte-identically.
- `validate_audio_renditions` is now public (issue #1428 slice 2b) so hosts can validate declarations at config time. A segment published with no media bytes now renders as `EXT-X-GAP` (it occupies its media sequence number without media).
- Multivariant playlists can declare separate audio renditions: `HlsOriginBuilder::audio_renditions(Vec<AudioRenditionDecl>)` emits one `#EXT-X-MEDIA:TYPE=AUDIO` per declaration before the variants and sets `Variant.audio` per referenced group; `HlsOriginBuilder::closed_captions_none(bool)` emits `CLOSED-CAPTIONS=NONE`. Default (no declarations) keeps the previous byte-identical output. Typed `HlsOriginBuildError` variants validate the declarations at `build()` (non-empty group/name/language/uri, unique NAME per group, exactly one DEFAULT=YES per group and DEFAULT implies AUTOSELECT, identical members across groups); a URI equal to the media playlist name is `HlsMasterError::AudioRenditionUriEqualsMediaPlaylist` at render time.
- I-frame (trick-play) playlists now carry LL-HLS directives: `EXT-X-PART-INF` (PART-TARGET), `EXT-X-SERVER-CONTROL` (CAN-BLOCK-RELOAD, PART-HOLD-BACK, HOLD-BACK, CAN-SKIP-UNTIL, CAN-SKIP-DATERANGES), and an `EXT-X-RENDITION-REPORT` pointing back at the primary media playlist (RFC 8216bis §4.4.5.4 SHOULD). Apple's `mediastreamvalidator` no longer reports the PART-INF/server-control findings against the live origin for the I-frame variant.
- Playlist Delta Updates (RFC 8216bis §6.2.5.1): `BlockingQuery` now carries a typed `_HLS_skip` directive (`SkipDirective::Yes`/`V2`) and the origin renders an `EXT-X-SKIP` delta update (omitting segments older than the Skip Boundary, `MEDIA-SEQUENCE` unchanged) when `CAN-SKIP-UNTIL` is advertised; ignored otherwise. With `YES` every `EXT-X-DATERANGE` tag stays; `v2` also omits older dateranges and reports them via `RECENTLY-REMOVED-DATERANGES`. The origin now advertises `CAN-SKIP-UNTIL` (6x Target Duration) and `CAN-SKIP-DATERANGES=YES`. `_HLS_primary` is accepted and carried opaquely. `HlsOrigin::http_priority` exposes the RFC 9218 urgency for a request (playlist=1, part/segment=2). `_HLS_skip` is ignored when the playlist has no `CAN-SKIP-UNTIL` or carries `EXT-X-ENDLIST` (this origin never emits ENDLIST).
- `Error::NotMedia { id }` (additive; `Error` is `#[non_exhaustive]`): a Part/Segment body that is not media for its container is rejected by `on_resource` instead of being consumed silently. MPEG-TS needs the sync byte on at least half of its 188-byte lanes (ISO/IEC 13818-1 §2.4.3.2), ISO BMFF a complete `moof` then `mdat` (ISO/IEC 14496-12 §8.8.4) or a progressive movie (still `Error::NotFragmented`). Structurally valid media with zero samples is still accepted. A non-`0x47` body used to be buffered forever as "waiting for an init" a TS playlist never has, ending a VOD cleanly with samples missing.
- `HlsClient::retry_resource(id)`: re-request a failed Part/Segment with its original URL and byte range without a playlist reload, for a VOD playlist (`EXT-X-ENDLIST`) that has no reload to do it.
- `HlsClient::skip_resource(id)`: give up on a Part/Segment: it is never requested again, the TS timeline restarts (the old timeline's held-back access units are flushed first) and `Output::Discontinuity` follows; a skip of the last open segment of an ended playlist ends the stream.
- `Error::InitUndecodable` (additive; `Error` is `#[non_exhaustive]`): a fetched Media Initialization Section with no complete `moov` box was accepted and only failed later as an endless series of segment demux errors. It is now rejected at once, the slot is marked failed, and `retry_init()` fetches it again.
- `Output::TrackSkipped { track_id, fourcc, reason }` (additive; `Output` is `#[non_exhaustive]`): a track of an fMP4 init the demuxer could not model (an encrypted `encv`/`enca` sample entry, an unrecognised codec) was dropped silently although `Media::skipped` named it. Emitted once per track and init; a stream whose every track is skipped still produces an empty `Output::Tracks`.
- `Output::FragmentDamaged { id, skipped }`: `moof` fragments of a Part/Segment the demuxer had to skip (`Media::degraded`), notably those whose sample data offset points outside the resource (absolute `tfhd` base-data-offset). The samples of the intact fragments are still emitted.
- `Error::NotFragmented { id }`: a segment of an fMP4 playlist that is a progressive movie (`moov`, no `moof`) used to demux to zero samples without an error.
- `Output::TrackDropped { track_id, stream_type }` (additive; `Output` is `#[non_exhaustive]`): a TS-segment elementary stream that cannot be carried in fragmented MP4 (`!is_muxable_in_bmff`, e.g. SCTE-35/ID3/private data) is no longer dropped silently. Emitted each time the demuxer announces the track; a consumer reporting it deduplicates by `track_id`.
- `HlsClient::set_playlist_base(url)`: the URL relative playlist, segment, key and map URIs resolve against (the final URL of a playlist response after redirects, RFC 3986 section 5.1.3). Reloads keep requesting `playlist_url()`; the base is cleared when the client switches playlist.
- `HlsClient::endlist_seen()` and `HlsClient::target_duration_secs()`: read-only accessors for the playlist's VOD/live state and `EXT-X-TARGETDURATION` (broadcast-client playout gate, issue #1455).
- HLS `METHOD=AES-128` decryption in `HlsClient` (issue #1459, slice S1): new `Action::FetchKey { id, url }`, `KeyId`, `HlsClient::on_key` / `on_key_error`. Keys are fetched once per URI, segments are held until the key arrives, then decrypted (IV attribute or big-endian Media Sequence Number) before demuxing. New errors `BadKeyLength`, `UnrequestedKey`, `DecryptFailed` and `UnsupportedEncryption` (SAMPLE-AES and other methods, encrypted `EXT-X-MAP`, I-frames-only, partial segments). The `tokio` adapter fetches keys itself. Depends on `transmux` with the `sample-aes` feature.
- `HlsClient` now accepts a master (multivariant) playlist URL: `on_playlist` detects `#EXT-X-STREAM-INF`, parses `broadcast_hls::MasterPlaylist`, emits `Output::Master(MasterSelection)`, and follows the selected variant. New types `VariantPolicy`, `VariantInfo`, `RenditionInfo`, `MasterSelection`; `set_variant_policy` and `select_variant` for policy-driven and manual variant switching. Audio/subtitle renditions with a URL are exposed (not fetched) for a second client.
- `HlsOrigin::render_playlist` now derives `#EXT-X-PROGRAM-DATE-TIME` for closed and open segments from the trunk time anchor plus `Trunk::segment_start_time` (Apple authoring 8.4); emits nothing when the anchor or a segment start is unknown. Live and I-frame playlists now always emit `#EXT-X-DISCONTINUITY-SEQUENCE` (including `:0`) (Apple authoring 8.17).
- `HlsOrigin` now computes, stores and renders an I-frame trick-play playlist: `HlsRequest::IFramePlaylist { track_id, query }`, `HlsOrigin::iframe_playlist_name(track_id)`, and `HlsOrigin::render_iframe_playlist` produce an `#EXT-X-I-FRAMES-ONLY` media playlist with `BYTERANGE=len@0` per entry, derived from the first video sample of each segment (sync sample starting at the mdat payload start).
- `HlsOrigin`'s master playlist now carries `FRAME-RATE` (Apple HLS Authoring Specification item 9.15; RFC 8216bis §4.4.6.2) as the maximum nominal frame rate across all video tracks, derived solely from an SPS's VUI timing via `transmux::nominal_frame_rate_millihertz` (H.264 and HEVC; HEVC uses the HRD fixed-pic-rate tier when present, else the ClockTick convention). Codecs without VUI timing omit it (never invented); audio-only origins omit it; a new init clears it.
- `HlsOrigin` now derives and advertises `VIDEO-RANGE` (`HLG`/`PQ` only; SDR/unknown omitted) in the master playlist from the first video track's display colour description (RFC 8216bis §4.4.6.2).
- `HlsOrigin` now derives and advertises `RESOLUTION` in the master playlist from the first video track (AVC/HEVC) display geometry: square-pixel presentation size (cropped output, rescaled by SAR), via `transmux::presentation_size`. Audio-only origins omit it.
- `HlsOrigin`'s master playlist now carries `AVERAGE-BANDWIDTH` (Apple HLS Authoring Specification item 9.14; RFC 8216bis §4.4.6.2): the mean segment bitrate over every segment the origin has drained, `round(sum(bytes) * 8 / sum(seconds))`, surviving playlist-window eviction. It is clamped to `BANDWIDTH` (a mean can never exceed the peak) and omitted, never invented, until a segment with a measurable duration has closed. Requires `broadcast-hls`'s new typed `Variant::average_bandwidth`.
- `HlsClient` now emits `Output::Tracks(Vec<transmux::TrackSpec>)` (the full current track set) and `Output::DisplayChanged { track_id, pts, display }` (from `DemuxEvent::DisplayChanged`). TS path emits `Tracks` immediately before every re-synthesized `Init`; fMP4 path emits `Tracks` once after the first `Init` and again only when a new `Init` yields a different spec set. `DisplayChanged` flushes the affected track's pending samples first so output order matches sample order.

### Changed
- I-frame playlist `EXT-X-RENDITION-REPORT` now uses the real configured media playlist name instead of the hardcoded `"media.m3u8"`; threaded through `HlsRequest::IFramePlaylist::media_playlist_name` (adapter supplies `LlHlsState::playlist_name`).
- Master playlist `BANDWIDTH` is never fabricated: `HlsOrigin::master_playlist` keeps returning `HlsMasterError::BandwidthUnknown` (hosts map to HTTP 503 with `Retry-After`) until a segment with a measurable duration has been drained or `HlsOriginBuilder::declared_bandwidth_bps` is set; once measured it ratchets up only and never drops on a later smaller segment.
- `EXT-X-TARGETDURATION` is now frozen at the first render that has at least one segment in the window (RFC 8216 §4.3.3.1): once published it never changes; longer later segments are counted, not re-advertised. Previously it tracked the running maximum and could move between playlist versions. Because the value can no longer grow, it is now rounded up (`ceil`) rather than to the nearest integer, so a later segment up to half a second longer than the frozen maximum still satisfies the §4.3.3.1 rule (EXTINF rounded to the nearest integer <= TARGETDURATION). Wire-visible: a stream with 5.1 s segments now advertises `EXT-X-TARGETDURATION:6` instead of `5`, and `HOLD-BACK`, `CAN-SKIP-UNTIL` and the implicit three-target-duration hold-back of non-LL clients scale with it (18 s instead of 15 s).
- The structural "is this body media" checks behind `Error::NotMedia` (TS lane lattice, `moof`+`mdat`, progressive `moov`) are now `container-probe::segment::{ts_structure, media_fragment, progressive_movie}` instead of private functions; behaviour is unchanged. New dependency on `container-probe` 0.2 (`no_std`+`alloc`).
- I-frame (trick-play) playlist segment URIs now use the `iframe-seg-{track}-{instance}-{seq}.m4s` prefix instead of `seg-…` (issue #1422). The bytes behind an I-frame URI are always the stored segment bytes, so the advertised `#EXT-X-BYTERANGE` length (measured on the stored bytes) can never drift under DASH `emsg` splicing. `parse_immediate` resolves `iframe-seg-…` to the same `ImmediateResource::Segment` (immutable when instance-named). `seg-…` names are unchanged.

### Fixed
- `HlsOrigin` serialises whole drains of the trunk into its playlist window, so a request arriving while another is draining waits for the complete window instead of rendering a partial one: concurrent first requests could get a media playlist with `EXT-X-MAP` but no segments, or a master with a wrong `AVERAGE-BANDWIDTH` or no `FRAME-RATE` (issue #1637).
- `EXT-X-TARGETDURATION`, and with it `HOLD-BACK` and `CAN-SKIP-UNTIL`, now follows the largest target duration across an origin's sibling renditions, so every Media Playlist of a route carries the same `EXT-X-SERVER-CONTROL` attributes and values (RFC 8216bis section 6.2.4, Apple HLS authoring spec 5.6). Each playlist used to derive them from its own segments, so an audio rendition with shorter segments advertised `HOLD-BACK=12` next to the video's `33` (issue #1621).
- `FRAME-RATE` is now also emitted for MPEG-TS-container (TS-HLS) variants whose video carries no VUI timing, e.g. iPhone camera originals (issue #1614; Apple HLS authoring spec item 9.15, RFC 8216bis section 4.4.6.2). It is measured per drained segment from the demuxed video samples' DTS deltas (unwrapped through `broadcast_common::clock33`), and the origin reports the highest per-segment mean rate over the segments currently in the playlist window, so a variable-rate stream reports its maximum rather than its overall mean and a segment with broken timestamps ages out when it leaves the window. A segment with fewer than two samples or zero measured duration is ignored. The same maximum rule now applies to fMP4 origins; constant-rate output is unchanged.
- An I-frame playlist request carrying both `_HLS_msn` and `_HLS_part` now waits on the Media Sequence Number and is served, instead of answering 400. RFC 8216bis section 6.2.5.2 makes only `_HLS_part` without `_HLS_msn` a Bad Request; Apple's `mediastreamvalidator` sends `_HLS_msn=M&_HLS_part=N` to the I-frame playlist of a low-latency route (issue #1594 investigation).
- A playlist served from a subdirectory (a split-audio rendition at `audio/a0.m3u8`) now references the init, segment and part resources, which sit at the stream root, as `../name`. Its bare names resolved to `audio/name`, which nothing serves, so a client following RFC 3986 could not load a single audio resource (issue #1599; Apple `mediastreamvalidator` reported it as 'Media file does not exist').
- The `EXT-X-RENDITION-REPORT` an I-frame playlist carries for its media playlist now reports the media playlist's own live edge, with `LAST-PART` when the media playlist has Partial Segments and `LAST-MSN` of the last Partial Segment (RFC 8216bis section 4.4.5.4: `LAST-PART` is required if the Rendition contains a Partial Segment). It reported the last closed segment with no `LAST-PART`. A media playlist still carries no report for the I-frame playlist: Appendix B.1 makes that a SHOULD, Apple's validator rejects it as "Unknown rendition report", and on a route with one media playlist its finding "No rendition reports in low-latency playlist" has no spec-conforming remedy (issue #1595).
- A low-latency media playlist now renders `EXT-X-PRELOAD-HINT` for part 0 of the next Media Sequence Number in the moment after a segment closes and before its successor has a part (issue #1577). RFC 8216bis Appendix B.1: a Playlist that contains an `EXT-X-PART` tag but no `EXT-X-ENDLIST` tag also contains an `EXT-X-PRELOAD-HINT` for the next Partial Segment. The hinted resource blocks until produced, as other hinted parts do.
- A low-latency WebVTT origin now renders the same `EXT-X-SERVER-CONTROL` attributes and values as a primary origin with the same low-latency configuration (`CAN-BLOCK-RELOAD`, `PART-HOLD-BACK`, `HOLD-BACK`, `CAN-SKIP-UNTIL`, `CAN-SKIP-DATERANGES`), as RFC 8216bis section 6.2.4 requires of every Media Playlist in a presentation (issue #1589). Because it advertises `CAN-SKIP-UNTIL`, it now answers `_HLS_skip` with an `EXT-X-SKIP` delta update.
- **An `EXT-X-MAP` whose URI query changes on every reload is the same init.** The init identity was the full resolved URL, so a CDN that re-signs the map URI (as it re-signs segment URIs, whose continuity already ignores the query) made the client refetch the init on every playlist reload and re-announce `Output::Tracks` each time. The identity is now the resolved URL without its query plus the `BYTERANGE`; a different path or byte range is still a new init. The slot keeps the newest URI (and its fresh token) for any later fetch or `retry_init()`.
- **Every segment is demuxed with the init of its own `EXT-X-MAP` run** (RFC 8216 §4.4.4.5: a map applies to every following segment until the next map). The client used to plan one init from the playlist's *last* map, so a VOD (or a join window) with a mid-roll init change never fetched the first init and decoded the earlier segments with the wrong one (50 H.264 samples read as HEVC, the audio lost). It now keeps one init per map-run, binds each Media Sequence Number to the init that precedes it, fetches each init once, and replays segments that arrive before their init once it is in. Behaviour changes: inits are fetched **one at a time**, in playlist order (`ResourceId::Init` names the one in flight, so a second concurrent fetch could not be told apart); the first init is announced as `Output::Init` as soon as it arrives, every later init (and a return to an earlier one) is announced lazily, immediately before the first resource demuxed with it and after that resource's `Output::Discontinuity`, followed by the matching `Output::Tracks`; `retry_init()` retries every failed init; the map key of each run is the `EXT-X-KEY` preceding that `EXT-X-MAP` line (an unusable encrypted map skips only the segments of its run). Held inits no segment still being fetched refers to are pruned, the newest is kept.
- Live TS-HLS (no `EXT-X-ENDLIST`) now starts emitting once a media segment has been fully fed: a PID the PMT declares that sent nothing in the segment no longer holds its program back until an `ENDLIST` that a live playlist never has (`StreamingTsDemux::release_silent_heads` after every whole segment; parts are not segment ends).
- `EXT-X-DISCONTINUITY` on a TS playlist restarts the demuxer's timeline (`StreamingTsDemux::restart_timeline`) instead of discarding the demuxer: the track set and track ids are kept, so a PID whose parameter sets are not in the new timeline's first segment (a segment that opens mid-GOP) is no longer lost, and no `Tracks`/init is re-announced for an unchanged track set. The old timeline's final access units are still flushed before `Output::Discontinuity`, and the segment that straddles the seam loses at most its in-flight PES per PID.
- A TS segment carrying an opaque PES data track (e.g. `stream_type` 0x06 private data) made the synthesized init fail with `UnmuxableDataTrack`, so every segment was rejected and a live playlist retried forever with no `Tracks`/`Samples`. Tracks `build_init_segment` cannot carry (`!is_muxable_in_bmff`) are now left out of the track set, the synthesized init and the emitted samples.
- A query string that differs between two windows is a re-signing (not an origin restart) only when it differs on every shared segment; a window where some shared segments keep their query and others change it is an origin restart (`Output::Discontinuity`).
- `EXT-X-SKIP` delta reloads: the merged playlist (skip cleared) is now the baseline for the next delta, and the key tags dropped with the skipped prefix are restated on the merged first segment, so media sequence numbers, AES IVs and keys stay right after the window slides past the first full playlist. A delta that cannot be merged is answered with `Error::DeltaNotMergeable` and a plain (non-delta) playlist request instead of mis-numbered segments.
- The `EXT-X-PRELOAD-HINT` part is requested once, not on every reload (it produced `DuplicateResource` and advanced the byte-range cursor each time).
- `on_key` with a wrong-length body now clears the in-flight key so the next reload requests it again.
- A failed init no longer lets a VOD stream end with `EndOfStream`; new `HlsClient::retry_init()` re-requests it (a live playlist's next reload already did), and `ensure_playlist_reload()` queues a plain reload when the core rejected a playlist before scheduling one.
- Encrypted segments waiting for a key are pruned with the window and capped at 64 MiB (oldest dropped, `Error::PendingKeyedOverflow`). Key maps are pruned with the window (a per-reload tokenised key URL no longer leaks), key ids are never reused, and a key whose segments left the window is fetched afresh when its URI returns.
- The non-blocking reload wait is capped at 60 s whatever `EXT-X-TARGETDURATION` claims.
- An init is requested again when only its `BYTERANGE` changes on the same URI. (An origin offering several different `EXT-X-MAP`s within one window is still served by the latest one only.)
- A segment URL re-signed on every reload (same path, different query) is no longer an origin restart.
- One unsupported or undecryptable segment (SAMPLE-AES, encrypted parts, ...) fails only that segment: it is skipped, the error is returned after the rest of the playlist was processed, and the reload is still queued. AES-128 with `EXT-X-MAP` is accepted: a map declared before the key is plain, a map after an AES-128 key is decrypted with it (explicit IV, else the Media Sequence Number of the first segment using it).
- Behaviour change: a segment whose `on_resource` failed (demux, decrypt) is requested again by the next reload instead of staying marked requested.
- `HlsClient` no longer rejects a whole playlist when clear segments follow a non-identity (FairPlay/Widevine) key: `METHOD=NONE` ends every `KEYFORMAT` (RFC 8216bis §4.4.4.4), and a segment covered only by an unsupported `KEYFORMAT` is skipped and reported after the rest of the playlist is processed.
- A per-segment `FRAME-RATE` measurement above 300 Hz is dropped (implementation-defined sanity cap), so one segment with broken timestamps cannot make the master playlist advertise an absurd `FRAME-RATE`.

## [0.9.0] - 2026-10-17
### Documentation
- README restructured: what the crate does and does not do, a standards-supported table (edition, scope, status), feature-flag table, a doctested quick start and related crates; crate-root docs now render the README (or are kept in step with it). The former published name `ll-hls-runtime` is noted.

### Changed (BREAKING: epoch — requires broadcast-common 10)
- Builds against new caret epochs of workspace siblings (`broadcast-common` 9 -> 10, `broadcast-auth` 0.4 -> 0.5, `broadcast-hls` 0.3 -> 0.4, `media-plane` 0.6 -> 0.7, `timed-metadata` 0.6 -> 0.7, `transmux` 0.26 -> 0.27). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2), whatever its own API diff. `Serialize::to_bytes` was removed (use `try_to_bytes`); consumers must resolve a single `broadcast-common` 10.

### Changed

- **BREAKING (#1188):** `server::SegmentSeq`/`PartIndex` are now re-exports of `media_plane::ids::{SegmentSeq, PartIndex}` (one canonical definition); `ClosedSegment::sequence_number` and `ClosedSegment::new`'s first argument are `SegmentSeq`.

- **BREAKING (#1159):** `DEFAULT_TRACK_ID` is a `transmux::TrackId`; `HlsOrigin::render_playlist` and the client `Output::Samples { track_id }` take/return `TrackId`. New `server::{Generation, SegmentSeq, PartIndex}` newtypes: `HlsOrigin::init_name(track_id, generation)` takes a `Generation` and `ClosedSegment::init_generation`/`with_init_generation` are `Generation`; the private `segment_name`/`part_name`/`resident_part_specs` take `SegmentSeq`/`PartIndex`, so a swapped argument is a compile error. Wire names (`seg-1-5-7.m4s`, `init-1-5-2.mp4`, `part-..`) are unchanged and pinned by `resource_names_place_every_distinct_id_in_its_own_slot`.

## [0.8.0] - 2026-10-13

### Changed
- Dependency epoch bump: `transmux` 0.25 → 0.26 and `media-plane` 0.5 → 0.6. No other change.

## [0.7.0] - 2026-10-05

### Security
Security fix. Upgrade if you use `client::tokio_client::TokioClient` with
`TokioClientConfig::auth` set.

### Fixed
- `TokioClient` sends `TokioClientConfig::auth` credentials (Basic, Bearer,
  and Digest challenge answers) only to the playlist URL's origin (scheme +
  host + port); requests a playlist directs to any other host go without an
  `Authorization` header.
- `TokioClient` no longer retries a resource fetch answered with a `4xx`
  other than `408`/`429` (e.g. a `404` for a stale preload hint); it goes to
  `HlsClient::on_error` at once instead of after the full backoff.

- Defect 7: relative playlist references containing `..` were joined textually (`http://h/a/b/../x.m4s`); see the URL resolution entry above.
- `HlsOrigin`'s locks are poison-tolerant (a panic in one request no longer
  panics every later one), `render_playlist` copies the window and releases
  its lock before querying the `Trunk`, and a request with no segment
  published since the last drain skips the cursor and window locks (audit
  r09-O4, #1089, #1134).
- Client state no longer grows for the life of a pull: every record keyed by
  a Media Sequence Number below the playlist's first segment, and the
  byte-range cursor of every URL a full playlist no longer references, is
  dropped after each playlist; a fetch still in flight keeps being accepted
  (#1089).
- `HlsClient`'s Media Sequence arithmetic, `EXT-X-SKIP` merge index and part
  indexes use checked/`try_from` conversions instead of `as` casts and
  unchecked additions (#1089).
- `server::engine`'s DATERANGE-per-window render now follows
  `timed-metadata::daterange::DateRange::to_tag_line`'s new fallible
  signature (issue #1140): an event whose DATERANGE can't be rendered as a
  valid attribute list (e.g. a `"`/CR/LF from an upstream
  `segmentation_upid`, or a non-finite duration) is skipped for that
  window, the same treatment already given to a `to_daterange` failure,
  rather than the crate failing to build.

### Added
- `server::HlsOrigin` now renders SCTE-35 cues published to the trunk's
  event ring as `#EXT-X-DATERANGE` tag lines in Media Playlists (issue
  #965). Events are per-segment via `Trunk::events_in_segment`, and carry a
  wall-clock `START-DATE` (via `timed_metadata::Timeline::with_anchor`) only
  once the trunk has been given a `time_anchor`; events skipped otherwise.
  Rendered after the unconditional `#EXT-X-MAP` line under `Container::Fmp4`.
  Purely internal to `render_playlist` — no new public API on `HlsOrigin`.

- `HlsClient::next_wait()` (the queued `WaitMs` hint as a `Duration`, `no_std`) and `HlsClient::poll_timeout(&mut self, now)` (`std`): the wait's ABSOLUTE deadline, anchored at the first query and identical on every re-query until the wait is drained with `poll()`, so unrelated wake-ups cannot re-arm it. A wait is queued behind the fetches `on_playlist` queued with it, so it is reported once those are drained.
- `server::HlsOrigin::master_playlist(name)` — a master playlist whose
  `BANDWIDTH` is the measured peak segment bitrate (segment bytes over
  duration, rounded up, never lowered when the peak segment leaves the
  window) and whose `CODECS` is derived from the init segment; before the
  first closed segment it falls back to the 5 Mb/s estimate. New
  `HlsOrigin::set_track_specs` supplies the tracks for a TS origin, which has
  no init segment to read (#1089). Its error is the typed, `#[non_exhaustive]`
  `server::HlsMasterError` (`BandwidthOverflow`, `Render`).
- `server::HlsOriginBuilder::media_sequence_offset(u64)`,
  `server::HlsOrigin::media_sequence_offset()` and
  `server::HlsOrigin::next_media_sequence()` — a fresh `Trunk` restarts its
  segment numbers at 1, so an origin replacing another (a reconnect) passes
  `previous.next_media_sequence()` as the offset: the Media Sequence Number
  in the playlist and `_HLS_msn` then keeps increasing (RFC 8216bis §6.2.2),
  skipping the number the previous origin's *open* segment was shown with
  (its parts were already served) (#1089).
- `server::HlsOriginBuilder::instance(u64)`, `server::HlsOrigin::instance()`
  and `server::HlsOrigin::init_name(track, generation)` — the per-origin
  instance token (see the naming entry under "Changed (breaking)");
  `server::ClosedSegment::init_generation` (and `with_init_generation`) names
  the init generation a segment was cut against (#1030).
- `client::Error::DuplicateResource` and `client::Error::MediaSequenceOverflow`
  (`Error` is `#[non_exhaustive]`); `server::HlsOriginBuildError::ZeroPartTarget`,
  `MediaSequenceOffsetTooLarge` and `InvalidTargetDuration` (a NaN, infinite,
  zero or negative `target_duration_secs` is a build error instead of reaching
  `EXT-X-TARGETDURATION`) (#1089).

### Changed (breaking)
- **`reqwest` 0.12 → 0.13.** `tokio::TokioError::Http`'s `source` is still
  `reqwest::Error`, but the `reqwest` type's epoch changes. The `tokio`
  feature's `rustls-tls` feature slot is renamed to `rustls` (reqwest 0.13's
  name).

- `client::TokioClientConfig` gained `connect_timeout` (10 s), `jitter` (`true`) and `cancel` (a `tokio_util::sync::CancellationToken`) with `with_auth`/`with_cancel`/`with_connect_timeout`/`with_jitter`: a struct literal without `..Default::default()` no longer compiles. Once `cancel` fires, `TokioClient::next_output` abandons its in-flight request or backoff sleep and returns `Ok(None)`. Retries use `backon`'s exponential schedule with jitter (each delay `d` becomes a random value in `[d, 2d)`, clamped to `max_retry_backoff`, which stays a hard maximum); `TokioError::Stalled` replaces the 10 ms defensive sleep when the core queued no action and the stream had not ended (never observed); byte ranges are sent as a typed `headers::Range`. The `tokio` feature now needs `backon`, `headers` and `tokio-util`.
- Playlist URI resolution is RFC 3986 (`url::Url::join`): `..` segments are resolved (`../x.m4s` against `http://h/a/b/p.m3u8` is `http://h/a/x.m4s`, not `http://h/a/b/../x.m4s`) and a `://` inside a relative reference's query no longer makes it look absolute. Results are normalised (`HTTP://H.Example/X` becomes `http://h.example/X`, spaces are percent-encoded, a default port is dropped). A relative playlist URL still gives a relative result.
- `Action::playlist_request_url` builds the query with `query_pairs_mut`: the `_HLS_msn`/`_HLS_part`/`_HLS_skip` pairs now precede a fragment (`...?a=1#f` gives `...?a=1&_HLS_msn=5#f`; the old string builder produced `...?a=1#f&_HLS_msn=5`, where the pair was part of the fragment and never sent).
- `EXT-X-PROGRAM-DATE-TIME` is parsed with `jiff::Timestamp`: a leap second (`23:59:60`) is clamped to `:59`, where the hand-written parser added 60 s to the minute.
- **Every resource name served `immutable` carries a per-origin instance
  token** (audit r09-C2, #1030). `HlsOrigin::instance()` is a number that
  differs for every origin built — in this process (strictly increasing) and
  across process restarts (seeded from the wall clock in milliseconds, no
  persistence needed) — and is part of every cached-`immutable` name:
  `init-{track}-{instance}-{generation}.mp4`,
  `seg-{track}-{instance}-{msn}.{ext}`,
  `part-{track}-{instance}-{msn}.{idx}.{ext}`. A name therefore maps to one
  origin's bytes for ever: a reconnect (a new `Trunk`, numbers restarting,
  possibly a different SPS/ASC), a restart with no DVR, a replacement origin
  reusing the open segment's number — none can put new bytes under a name a
  cache holds. Playlists name these URIs, so players are unaffected; a
  request carrying another instance's token is `NotFound`. The token-less
  `seg-{track}-{msn}`/`part-{track}-{msn}.{idx}` (DASH/Smooth templates cannot
  carry the token) still resolve but are `CachePolicy::NoCache`, as is the
  bare `init-{track}.mp4`, which now means "the current init". The pre-release
  two-field `init-{track}-{generation}.mp4` form is gone.
  A changed init (`set_init` with different bytes) is a new generation; the
  last 8 stay resolvable. The playlist's `EXT-X-MAP` now sits on the segments
  (each names the init it was cut against) instead of one unconditional line,
  with `EXT-X-DISCONTINUITY` before the first segment using a new generation —
  and, as rendered by `broadcast-hls`, **before** that segment's
  `EXT-X-MAP` (previously the one `EXT-X-MAP` line came first, before every
  segment-level tag) (#1030).
- The offset passed to `HlsOriginBuilder::media_sequence_offset` for a
  replacement origin is now `previous.next_media_sequence()` (was
  `.saturating_sub(1)`): the previous origin's open segment number is skipped
  (#1030).
- **`HlsClient` treats a Media Sequence Number below the previous playlist's
  as an origin restart** (audit r09-C3, #1031) unless it is an older copy of the
  same stream — the numbers a window shares with the previous one name the same
  segments (URI, duration, byte range, `PROGRAM-DATE-TIME`), or, for a wholly
  older window, `PROGRAM-DATE-TIME` shows it ends before the previous one began
  (its segments are then skipped, never delivered behind what was delivered).
  A restart to an equal or higher number is detected the same way (a shared
  number naming a different segment or time, or a decreasing
  `EXT-X-DISCONTINUITY-SEQUENCE`), as is a name reused under a lower number.
  On a restart: all
  sequence-keyed state, queued-but-unpolled fetches and the init are dropped,
  the live-edge join is redone, and `Output::Discontinuity` is emitted, so
  new segments reusing delivered numbers are no longer skipped as "already
  delivered". A response still in flight for the old numbering is rejected as
  `Error::UnrequestedResource`. Undetectable from the playlist alone (documented
  on `HlsClient`): an edge lagging by a whole window behind an origin with no
  `PROGRAM-DATE-TIME` and all-new names reads as a restart (one spurious
  `Discontinuity`), and a restart to a higher, non-overlapping number with a
  consistent discontinuity sequence and no `PROGRAM-DATE-TIME` reads as the
  client having fallen behind (#1031).
- **`TokioClient` retries a blocking or delta playlist reload that the origin
  rejects with a non-transient `4xx` once, at once, as a plain GET** of the
  playlist URL, instead of repeating the rejected URL forever (an origin
  restarted below the requested `_HLS_msn` answers `400`) (#1031).
- **`HlsClient` joins at the server's hold-back, not at the start.** On the
  first playlist it no longer fetches the whole window. A live playlist (no
  `EXT-X-ENDLIST`) is joined no closer to its end than `PART-HOLD-BACK` when
  the client is in Low-Latency Mode (`CAN-BLOCK-RELOAD=YES`; the open
  segment's parts count towards the distance), else the larger of `HOLD-BACK`
  and three Target Durations (RFC 8216 §6.3.3, RFC 8216bis §4.4.3.8/§6.3.3).
  `EXT-X-START` is honoured at segment granularity (a live start is pulled
  back to the hold-back); a VOD playlist without it is played from its start.
  The byte-range cursor advances over skipped segments, so omitted-offset
  `EXT-X-BYTERANGE` continuations stay correct (#1089).
- **`HlsClient::on_resource` rejects a second delivery of an id it already
  accepted** with `Error::DuplicateResource`, instead of emitting the samples
  twice and decrementing the outstanding-fetch count again (#1089).
- **`HlsClient` rejects a playlist whose `EXT-X-MEDIA-SEQUENCE` plus segment
  count overflows `u64`** with `Error::MediaSequenceOverflow` (it used to
  overflow-panic in debug and wrap in release) (#1089).
- **Classic MPEG-TS-segment HLS keeps one demuxer across segments**, so the
  33-bit PTS/DTS wrap is unrolled across a segment boundary and each
  segment's last access unit gets its real duration. As a consequence the last
  access unit per stream of a segment is emitted when the next segment
  arrives (at `EXT-X-ENDLIST` or `EXT-X-DISCONTINUITY` it is flushed). A new
  `Output::Init` follows when the track set changes, and the demuxer restarts
  at `EXT-X-DISCONTINUITY` (#1089).
- **`HlsOrigin` holds a part request open only for the hinted part.** A part
  request is `NotFound` at once unless it is the one after the last part the
  ring holds, in the open segment or the one after it (an evicted or
  never-hinted index, and anything more than two segments past the last
  closed one, no longer parks for the blocking timeout); a classic (non-LL)
  origin answers a request for a part the `Trunk` does not hold with
  `NotFound` (#1089).
- **`HlsOrigin` answers a playlist `_HLS_part` beyond the Advance Part Limit
  with `BadRequest`** (RFC 8216bis §6.2.5.2: three divided by the part target
  when that is under a second, else three, past the last part of the live-edge
  segment) instead of parking it (#1089).
- **`HlsOrigin` playlists keep `EXT-X-PART` tags on a closed segment** while it
  is within three Target Durations of the end (RFC 8216bis §6.2.2), and only
  when every part of it is still in the `Trunk`'s part ring (#1089).
- **`HlsOrigin` restarts its window when sequence numbers are not
  consecutive**, or after the cursor reports lost segments: the old entries
  roll off, the next segment is marked `EXT-X-DISCONTINUITY`, and
  `EXT-X-MEDIA-SEQUENCE` can no longer disagree with a segment's real number.
  `bytes_of` addresses exactly one entry (#1089).
- **`HlsOriginBuilder::window_segments` below 3 is raised to 3** (RFC 8216bis
  §6.2.2: a live playlist is never shortened below three Target Durations)
  (#1089).
- `HlsOriginBuilder::low_latency(0)` and an offset that cannot hold the `u32`
  sequence range are now build errors (#1089).
- `HlsOrigin::set_init` with an init that cannot be read now drops the
  `CODECS` derived from the previous init instead of keeping them (#1089).

## [0.6.0] - 2026-08-11

### Added
- `server::HlsOrigin::closed_segments()` — a snapshot of the origin's
  currently-advertised closed segments (sequence number, absolute
  `start_ns`, duration, discontinuity bit) as the new public
  `server::ClosedSegment` (with a `ClosedSegment::new` constructor, since
  the type is `#[non_exhaustive]`). Reuses the origin's existing live-
  window cursor rather than requiring a caller to open a second one on the
  same `Trunk` just to learn the same window `render_playlist` itself
  already renders. Added for multimux's DVR catch-up serving (issue #900),
  which needs to merge this origin's live window with a different segment
  source (an on-disk archive) over the same sequence-number space.

### Changed
- MSRV raised to **1.95.0** (issue #949). This removes the workspace's MSRV
  split: `webrtc-runtime`'s optional `media` feature needed rustc 1.88 (via
  `rcgen`), which had grown a dedicated CI job, six `--exclude` lanes and a
  guard script to contain. Adopting let-chains and `is_multiple_of` where the
  1.95 lints require them; no functional or API change.
### Fixed
- Doc accuracy (#941 rows 7-8): README install snippet corrected from
  `"0.1"` to `"0.5"` (the crate is 0.5.0). README now states explicitly
  that `server::HlsOrigin` does not emit `EXT-X-SKIP`/`CAN-SKIP-UNTIL`/
  `EXT-X-RENDITION-REPORT`, so the bundled client's Playlist Delta Update
  support (`ClientSession::merge_delta`) cannot be exercised against the
  bundled server. No behaviour change — the bundled server has never
  implemented server-side delta updates.
- `client::HlsClient` no longer panics (debug) or silently computes a wrong
  byte range (release) from an untrusted remote playlist's
  `EXT-X-BYTERANGE`/preload-hint length (RFC 8216bis §4.4.4.9/§4.4.5.3):
  `offset + length` — and the per-URL omitted-offset running cursor it
  accumulates into — is now checked (`checked_add`), returning the new
  `client::Error::ByteRangeOverflow` instead of wrapping. `merge_delta`'s
  `EXT-X-SKIP` `SKIPPED-SEGMENTS` handling (§4.4.5.2) got the same
  overflow guard, falling back to its existing "return the delta unmerged"
  path rather than panicking. `client::tokio_client::TokioClient`'s
  `Range:`-header builder got the matching `checked_add` guard
  (`TokioError::ByteRangeOverflow`) as defense-in-depth, though in normal
  operation the sans-IO core already rejects an overflowing range before
  it reaches the HTTP adapter. `broadcast_hls::MediaPlaylist::parse` places
  no upper bound on any of these values (confirmed while fixing this) —
  tracked separately as a `broadcast-hls` follow-up, not fixed here.

## [0.5.0] - 2026-08-05

### Changed
- Requires `transmux` 0.23 (epoch-pure caret bump from ^0.22).
- Requires `media-plane` 0.3 (epoch-pure caret bump from ^0.2).

## [0.4.0] - 2026-08-03

### Changed (Breaking)
- **Crate renamed** `ll-hls-runtime` -> `hls-runtime` (issue #868): the
  crate is gaining a non-low-latency mode, so the `ll-` name became wrong.
  A clean break — no deprecated alias, no re-export shim. `ll-hls-runtime`'s
  already-published versions stay live on crates.io, untouched.
- Public types dropped their `Ll` prefix: `LlHlsOrigin` -> `HlsOrigin`,
  `LlHlsRequest` -> `HlsRequest`, `LlHlsBody` -> `HlsBody`, `LlHlsClient` ->
  `HlsClient`. No other behaviour change.
- **`HlsOrigin::new` deleted**, replaced by `HlsOrigin::builder(trunk)`
  (issue #873): the old four-positional constructor made `part_target_ms`
  mandatory, so classic (non-low-latency) HLS was inexpressible. No
  compatibility shim — this crate is at 0.4.0, unpublished at the time of
  this change. `multimux`'s `HlsOrigin::new` call site is updated to the
  builder in the same release.

### Added
- `server::Container` (`Fmp4` / `MpegTs`, `#[non_exhaustive]`) and
  `HlsOrigin::builder(trunk)` -> `HlsOriginBuilder` (issue #873, closes #865):
  `HlsOrigin`'s origin can now serve classic HLS-of-TS (`.ts` segments, no
  `#EXT-X-MAP` by default) as well as fMP4, and container is orthogonal to
  low latency — `.container(Container::MpegTs)` and `.low_latency(part_target_ms)`
  are independent builder calls, so classic HLS (no low-latency tags at all)
  is finally expressible. `HlsOriginBuildError` (`#[non_exhaustive]`,
  `thiserror`) surfaces a missing `target_duration_secs`/`window_segments` as
  an error rather than a silent default.
  - RFC 8216bis §3.1.1's `EXT-X-MAP` rule for MPEG-2 TS is a disjunction
    (PAT+PMT in-band, *or* `EXT-X-MAP`), not a container restriction —
    `Container::MpegTs` omits the tag by default (matching `transmux`'s
    self-initialising TS segments) without forbidding it structurally.
  - `HlsOrigin::set_init` stays callable under `MpegTs` — a documented no-op
    (bytes stored, never advertised or served), so a caller sharing one code
    path across both containers need not branch.

### Changed
- `HlsOrigin`'s `_HLS_msn` abuse bound tightened from +4 to the spec's +2
  (RFC 8216bis §6.2.5.2 SHOULD: a `_HLS_msn` in excess of the Media Sequence
  Number of the current Playlist's last Media Segment plus two).
- The client/origin engines parse and render HLS playlists via `broadcast-hls`
  directly instead of reaching through `transmux::hls` for it (issue #878).
  `Error::PlaylistParse` now wraps `broadcast_hls::Error` instead of
  `transmux::Error` — a source-type change to a `#[from]`-wrapped variant,
  not a shape change to `Error` itself. Playlist docs moved from this
  crate's `docs/` to `broadcast-hls/docs/`, since they document the tags
  that crate now implements.

### Fixed
- The LL-HLS origin (`server::engine`) no longer supplies a hardcoded
  `EXT-X-VERSION:9` (`LL_HLS_VERSION`, deleted). `broadcast_hls::MediaPlaylist::to_m3u8`
  now computes the version from the content actually emitted (RFC 8216bis
  §8) — the true minimum for this origin's fMP4 playlist is 6, since none
  of the LL-HLS directives it renders (`EXT-X-PART`/`EXT-X-PART-INF`/
  `EXT-X-PRELOAD-HINT`/`EXT-X-SERVER-CONTROL`) carry any version requirement
  at all. The old hardcoded 9 over-declared and would have caused every
  client on protocol version 6, 7, or 8 to refuse a stream it could
  otherwise have played (issue #871).

> **Versions 0.1.0 through 0.3.1 below shipped under this crate's previous
> name, `ll-hls-runtime`** (tags `ll-hls-runtime-v0.1.0` .. `-v0.3.1`), and
> are still live on crates.io under that name — they are not versions of
> `hls-runtime`, whose own published history starts at 0.4.0. The rename came
> with the client+server split that made "ll-hls-client" wrong. The entries
> are kept because they are this code's real history.

## [0.3.1] - 2026-07-30

### Fixed
- Floor `media-plane` to `0.1.1`. The `^0.1` bucket also contains 0.1.0,
  which is built against `transmux` 0.20, so a consumer could resolve two
  `transmux` minors into one graph and hit trait-resolution errors pointing
  at this crate's internals (#858).

## [0.3.0] - 2026-07-30

### Changed (Breaking)
- `LlHlsRequest`, `LlHlsBody` (`server::engine`) now carry
  `#[non_exhaustive]` (issue #806's non_exhaustive drift-guard audit). A
  downstream `match` on either of these now needs a wildcard arm.
- The client's part-prefetch now ignores (rather than exhaustively assumes
  only `PART`/`MAP`) a future `PreloadHintType` variant from a newer
  `transmux`, consistent with that enum's own new `#[non_exhaustive]`.

### Added
- `tests/non_exhaustive_coverage.rs` drift guard (issue #806).

## [0.2.0] - 2026-07-28

### Fixed
- `server::engine`'s own test helpers and the `client_stepping`/
  `origin_playlist` examples called `Trunk::writer()` (the samples+events
  writer) instead of `Trunk::segment_writer()` to publish segments/parts — a
  stale call from before the `SegmentWriter` split that never actually
  compiled since (found via multimux plan step 5b's first successful
  `cargo test --workspace`/`--all-targets` across the whole workspace since
  then). No behaviour change to any shipped API — test/example-only.


- **Cleared this crate's share of the latest-stable clippy canary** (issue
  #770 — the non-blocking `clippy (latest stable)` CI job, which had been
  failing on `main` unnoticed across many merges): the `golden_gate`
  integration test builds its single-track init segment with
  `std::slice::from_ref(&spec)` instead of `&[spec.clone()]`
  (`clippy::cloned_ref_to_slice_refs`). Test-only, behaviour-preserving.

### Changed
- **BREAKING: `server::MediaStore`/`HealthState`/`SegmentWindowEntry`/
  `PlaylistOutcome`/`ResourceOutcome` are gone.** Media-plane implementation
  plan step 4: the LL-HLS origin is now [`server::LlHlsOrigin`], a
  `media_plane::egress::ServedEgress` that renders playlists and resolves
  blocking-reload/part-availability requests directly from a shared
  `media_plane::Trunk`, instead of a second, push-fed rolling-window store
  that duplicated exactly what the `Trunk` now holds. `server/store.rs`
  (732 lines of `MediaStore`) is deleted outright — live parts, whether a
  segment has closed, and the just-closed-segment-final-part-still-serves
  guarantee (multimux 0.2.1/0.2.2's hard-won bug fixes) all now fall out of
  the `Trunk`'s own live-part log with no cache of any kind on this crate's
  side. The one thing that genuinely cannot come from a `&Trunk` call alone —
  the rolling window of currently-advertised *closed* segments (bytes,
  duration, discontinuity bit), the lifetime-max segment duration, and the
  cumulative `#EXT-X-DISCONTINUITY-SEQUENCE` count — is assembled by
  `LlHlsOrigin` draining exactly **one** `Trunk` segment cursor, per this
  crate's own `media_plane::egress` module doc ("a `ServedEgress`
  implementation... keeps its own resolvable window in sync by draining
  [cursors]"), not a second `MediaStore`. See `docs/superpowers/plans/
  2026-07-26-media-plane-implementation.md` Step 4.
- The engine-level `BlockingQuery`/`DEFAULT_TRACK_ID`/`master_playlist_m3u8`
  are unchanged; the local `CachePolicy` duplicate is gone in favour of
  `media_plane::egress::CachePolicy`, re-exported via `LlHlsOrigin`'s
  `EgressResponse`.
- Dropped the `event-listener` direct dependency (now reached transitively
  through `media-plane`, whose `Trunk::listen` supersedes `MediaStore::listen`)
  and added `media-plane`/`bytes` (both gated by this crate's `std` feature,
  same as `event-listener` was).

### Removed
- **`multimux` no longer builds against this crate.** `multimux::store`
  re-exported `server::MediaStore`/`HealthState` directly, and
  `multimux::output::{llhls,dash,ll_dash}`/`origin::resource` called the
  deleted `resolve_playlist`/`resolve_resource`/`media_playlist_m3u8(&MediaStore,
  _)` shapes — none of that is a cheap adapter-level fix (it is `multimux`'s
  full `ServedEgress` port, scoped to plan Step 5, which this step
  deliberately does not half-port). `ll-hls-runtime`'s own `tests/
  golden_gate.rs`/`tests/glass_to_glass.rs` (both `tokio`-feature-gated,
  both depending on `multimux` as a dev-dependency) do not build until
  Step 5 lands.

## [0.1.1] - 2026-07-26

### Added
- **`client::LlHlsClient` now ingests classic MPEG-TS-segment HLS** (issue
  #760): a Media Playlist that never advertises an `EXT-X-MAP` (HLS v3, RFC
  8216 — the dominant legacy/IPTV form: self-contained `.ts` segments
  carrying their own PAT/PMT/PES, no separate init resource) routes each
  fetched Part/Segment through `transmux::TsDemux` instead of the fMP4/CMAF
  `transmux::Fmp4Demux` path, content-sniffed by the MPEG-TS sync byte
  (`0x47`) once the playlist itself is known to carry no map. The first
  successfully demuxed segment's recovered `TrackSpec`s synthesize the one
  `Output::Init` the crate's output contract requires (via
  `transmux::build_init_segment`), so downstream callers built against the
  fMP4 path (e.g. `multimux`'s `HlsPull`) need no TS-specific handling of
  their own. The fMP4/CMAF + LL (parts/preload-hint) path is entirely
  unchanged; the two never overlap for a single playlist.

## [0.1.0] - 2026-07-21

### Fixed
- **`MediaStore::window_segments`/`last_closed_segment_seq` no longer use a
  bare `.lock().unwrap()`.** Pre-release audit finding: these two lock sites
  (the bare-`_HLS_msn` reload path and the DASH `SegmentTemplate` window
  accessor) panicked on a poisoned `Mutex`, unlike the store's other 11 lock
  sites, which already tolerate poisoning via
  `.unwrap_or_else(std::sync::PoisonError::into_inner)`. Both now follow the
  same poison-tolerant pattern, so one panicking holder of the lock can no
  longer cascade into panics on ordinary requests.
- **`client::LlHlsClient::on_resource` now actually enforces
  `Error::UnrequestedResource`.** Pre-release audit finding: the variant's
  docs already claimed a `ResourceId` the client never requested was
  rejected, but `on_resource` never checked — any bytes for any id (a
  caller/driver bug, or a stale/duplicate delivery) were silently accepted.
  Now checked against the client's internal `requested` bookkeeping (`Init`
  against whether an init fetch is outstanding/cached), returning
  `Error::UnrequestedResource` instead.

### Changed
- **`server::master_playlist_m3u8` now takes a `media_playlist_name: &str`
  argument** (issue #663 "shared output auth + configurable playlist_name"):
  the master playlist's `#EXT-X-STREAM-INF` reference is the caller's
  configured media-playlist filename instead of the hardcoded `"media.m3u8"`
  literal, so a server (e.g. multimux's `Config::playlist_name`) can serve
  its media playlist under any `*.m3u8` name. Breaking: pass the intended
  filename explicitly (`master_playlist_m3u8("media.m3u8")` reproduces the
  old behaviour).
- **`client::tokio_client::TokioClient` now authenticates via `broadcast-auth`**
  (issue #663 P3c): `TokioClientConfig::auth` takes a
  `broadcast_auth::Credentials` (Basic/Digest/Bearer) instead of the ad hoc
  `Auth` enum (Basic/Bearer only) — fulfilling the TODO the field's doc
  comment carried since P3a. Basic/Bearer are still pre-applied on every
  request via reqwest's own helpers; Digest now works end-to-end: on a `401`,
  `TokioClient` reads `WWW-Authenticate`, computes the response via
  `broadcast_auth::Authenticator`, resends once, and caches the resulting
  authenticator (applied preemptively, advancing `nc`, on later requests).
  New `TokioError::Auth` variant for a challenge/response failure. Breaking:
  `tokio_client::Auth` is removed; construct `broadcast_auth::Credentials`
  instead (added as a `tokio`-feature-gated optional dependency).

### Added

#### Server (issue #663/#717 Stage 2)

- **`server` — the sans-IO LL-HLS origin engine** (Stage 2 of the
  ll-hls-runtime unification, issue #663/#717 —
  `docs/history/specs/2026-07-18-multimux-hub-design.md`, "ll-hls-runtime
  — client + server in one crate"), moved out of `multimux` behind the new
  `std` feature (needs `std::sync::Mutex`, unlike the no_std-capable
  `client`):
  - **`server::MediaStore`** — the protocol-neutral rolling in-RAM window
    (init/segments/live parts/`recent_parts`/health/max-segment-duration),
    moved verbatim from `multimux::store::MediaStore` **including the
    part-404-boundary fix** (`recent_parts`, so an in-flight preload-hint
    request for a segment's final part still resolves after the segment
    closes). The `tokio::sync::watch<u64>` progress signal is replaced with a
    runtime-agnostic wakeup: `MediaStore::progress_version()` (a monotonic
    counter) and `MediaStore::listen()` (an `event_listener::EventListener` —
    a plain `Future<Output = ()>` any executor, or none via its blocking
    `.wait()`, can drive), via the new `event-listener` dependency.
  - **`server::MediaStore::resolve_playlist`/`resolve_resource`** — the
    blocking-reload (RFC 8216bis §6.2.5.2) and part-availability decision
    logic as synchronous poll methods returning `PlaylistOutcome`
    (`Ready`/`WouldBlock`/`BadRequest`) / `ResourceOutcome`
    (`Ready`/`WouldBlock`/`NotFound`) — never blocking, never touching a
    clock. An async adapter (e.g. `multimux`) turns `WouldBlock` into an
    actual bounded wait via `MediaStore::listen()` + its own
    `tokio::time::timeout`; see the `server` module docs for the exact
    caller-driven wait-loop shape.
  - **`server::media_playlist_m3u8`/`master_playlist_m3u8`** — the LL-HLS
    playlist renderers, moved verbatim from
    `multimux::output::llhls::media_playlist_m3u8` **including the
    reentrant-lock deadlock fix** (`max_segment_duration()`/
    `target_duration_secs()` read *before* `MediaStore::with_segments_and_parts`'s
    lock).
  - **`server::CachePolicy`** (`Immutable`/`NoCache`) — the cache-control
    policy a resolved `ResourceOutcome::Ready` carries, for an adapter to
    apply as HTTP `Cache-Control`.

### Changed

- **Renamed `ll-hls-client` → `ll-hls-runtime`** (Stage 1 of the ll-hls-runtime
  unification; never published, so a free rename — no `0.1.0` behaviour
  change). The client engine moved under a `client` module
  (`ll_hls_runtime::client::LlHlsClient` etc., mirroring `rtsp-runtime`'s
  client+server split); an empty `server` module is reserved for the LL-HLS
  origin engine currently in `multimux`, to be folded in as Stage 2.

#### Client (issue #717)

- **`LlHlsClient` — sans-IO Low-Latency HLS playback client engine** (issue
  #717, slices 2-4). A caller-driven state machine in the same sans-IO shape
  as `srt-runtime` (#565): `poll()`/`next_output()` drain queued `Action`s /
  `Output`s; `on_playlist()`/`on_resource()`/`on_error()` feed responses back
  in. No socket, no clock, no `tokio`/`reqwest` dependency in the core.
  - **Reload scheduler** (slice 2): Blocking Playlist Reload
    (`_HLS_msn`/`_HLS_part`, RFC 8216bis §6.2.5.2) once a playlist advertises
    Low-Latency support, correctly distinguishing a bare `_HLS_msn` (waits for
    a closed segment) from `_HLS_part=0`; non-blocking-reload backoff derived
    from `#EXT-X-TARGETDURATION` for non-LL origins; best-effort `EXT-X-SKIP`/
    `CAN-SKIP-UNTIL` Playlist Delta Update merge.
  - **Fetch pipeline** (slice 3): `EXT-X-PRELOAD-HINT` part prefetch ahead of
    its own numbered appearance; `BYTERANGE` part/segment/map support
    (including the "omitted offset continues the previous sub-range" rule);
    the init segment (`EXT-X-MAP`) fetched once.
  - **Output adapter** (slice 4): ordered `Output::Init` then `Output::Samples`
    (real access units via `transmux::Fmp4Demux`, not opaque container bytes);
    `EXT-X-DISCONTINUITY` forwarded as `Output::Discontinuity`; parts already
    individually fetched are never double-counted when their parent segment
    later closes (dedup/coalescing); a non-LL playlist (no parts at all) plays
    via the full-segment fallback path; resources arriving before the init
    segment are buffered and replayed once it arrives.
  - Reuses `transmux::hls::MediaPlaylist::parse` (issue #717 slice 1) for the
    playlist model — this crate defines no playlist types of its own.
  - `tests/origin_loop.rs`: an in-process origin↔client loop against a real
    `transmux::ll_hls::LlHlsSegmenter`, asserting the exact blocking-reload
    `_HLS_msn`/`_HLS_part` requested, the preload-hint prefetch actually
    issued, ordered/deduped/byte-identical sample reconstruction, and the
    non-LL full-segment fallback path.
  - `CAN-BLOCK-RELOAD` (issue #717 slice 1 follow-up, fixed alongside slice
    5): reload scheduling now honours `transmux::hls::LowLatencyConfig::can_block_reload`
    rather than inferring blocking-reload support from `low_latency` being
    `Some` — an origin advertising `CAN-BLOCK-RELOAD=NO` (while still
    carrying `PART-INF`/`PART` tags) now correctly gets a plain, non-blocking
    reload paced by `Action::WaitMs`, never a blocking `_HLS_msn`/`_HLS_part`
    request. Covered by `tests/origin_loop.rs`'s
    `can_block_reload_no_yields_non_blocking_reload_with_backoff`.
- **`TokioClient` — tokio + reqwest (rustls) IO adapter** (issue #717 slice
  5), behind a new, non-default `tokio` cargo feature. Drives `LlHlsClient`
  over real HTTP: performs the blocking `_HLS_msn`/`_HLS_part` reload and
  plain playlist GETs, resource fetches (including `Range` byte-ranges),
  retries resource fetches with capped backoff before falling back to
  `on_error` (letting the next reload naturally re-request them), and
  retries a failing playlist reload indefinitely with capped backoff (the
  sans-IO core has no other recovery path for a playlist fetch failure).
  Optional HTTP Basic/Bearer auth via `TokioClientConfig::auth`, with a
  documented TODO to swap in the workspace's planned shared multi-scheme
  auth crate once it exists. Exposes `TokioClientStats` (playlist fetches,
  blocking reloads, resource fetches, preload-hint-triggered resource
  fetches) so blocking-reload/prefetch behaviour is externally observable,
  not just internally exercised. The sans-IO core (`client.rs`) gained no
  new dependency from this — `tokio`/`reqwest` are entirely behind the new
  feature.
  - `tests/glass_to_glass.rs` (gated on the `tokio` feature; epic #717's
    done-bar): drives `TokioClient` against a **real** `multimux`-served
    LL-HLS origin over real loopback HTTP, fed by a real-time-paced
    `transmux::ll_hls::LlHlsSegmenter` producer (live-shaped, ~30fps/120ms
    parts) — measures glass-to-glass latency (wall-clock push-to-emit,
    embedded per-sample) and asserts it is **sub-second**, asserts at least
    one Blocking Playlist Reload and one preload-hint-triggered resource
    fetch actually occurred (`TokioClientStats`), and asserts a genuinely
    non-LL playlist (no `PART` tags, served from a minimal hand-built axum
    origin) still plays via the full-segment fallback with zero blocking
    reloads.
  - `tests/golden_gate.rs` (gated on the `tokio` feature, `ffprobe`-gated,
    non-blocking CI lane — closes issue #717's last acceptance box,
    "Integrated into #569's golden-gate harness as the reference client"):
    `TokioClient` is now the **reference client** in the #569 player-validated
    golden gate. `transmux/tests/golden_gate.rs` (#569) validates only the
    origin half — transmux's own muxer output handed to an independent
    decoder (`ffprobe`). This closes the other half: demuxes the workspace's
    real `fixtures/ts/h264_aac.ts` capture (Main profile, 320x240, 25fps, 75
    real video frames) via `TsDemux`, live-paces those real samples through
    the same `LlHlsSegmenter`/`MediaStore`/`LlHlsOutput` origin stack
    `glass_to_glass.rs` uses, drives a real `TokioClient` against it over
    loopback HTTP, then muxes the **client's own** reconstructed init +
    samples (not the origin's) into a real fMP4 and hands that to `ffprobe`:
    asserts it decodes as H.264 at the source's resolution, and that
    `ffprobe -count_frames`'s own decoded frame count exactly matches the
    frames fed in — catching a drop/duplicate/reorder that corrupts the
    bitstream even when the container alone still looks well-formed. Also
    covers the non-LL/full-segment fallback path decoding correctly, and a
    self-test (`dropped_sample_changes_the_decoded_frame_count`) proving the
    frame-count oracle isn't vacuous. `.github/workflows/ci.yml`'s existing
    non-blocking `golden-gate` job now also runs this suite alongside
    transmux's.
