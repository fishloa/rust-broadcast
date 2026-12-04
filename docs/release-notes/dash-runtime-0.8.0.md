# dash-runtime 0.8.0

_Released 2026-12-04._

This release puts DASH duration-pattern planning and the live-origin engine in the sans-IO crate, and makes damage, limits and failure classes visible to callers. It follows dash-runtime 0.7.0 and matches the published ISO/IEC 23009-1:2026 text. It is a breaking release: every input takes the clock last, several configuration types have no default, and many re-exports moved to `broadcast-dash` and `broadcast-net`.

## Highlights

- `SegmentTimeline` duration patterns are planned from `S@p`/`S@pE`, with wrapping as the standard's example G.27 requires, negative `@r` and a caller-bounded segment count. New errors name an unknown pattern or an out-of-range entry (ISO/IEC 23009-1:2026 §5.3.9.6.5).
- The live-origin MPD engine moved out of `multimux` into `server`: `DashState`, Period splitting, `render_mpd_at`, `PresentationEpoch` and a rendered-MPD cache. Output is byte-identical to the renderer it replaces, so existing golden tests pass unchanged (issue #4229).
- One long-lived streaming MP4 stage per Representation is fed the Initialization Segment once and each media segment afterwards, rather than allocating `init ++ segment` per segment. A damaged segment costs only itself and following segments remain playable (issue #4244).
- `Output::Damage` reports what the reader skipped, altered or truncated in order with the outputs around it. `DashClientConfig::damage_policy` decides whether to report everything or fail at the report, and failed refreshes and skipped segments have their own reports.
- `PullLimits::validate` refuses `max_inflight_segments == 0` instead of reading it as one (#4702, R6-7).
- Scheme downgrades are refused by default: an `https` MPD no longer leads to an `http` fetch for a BaseURL, segment, `Location`, `UTCTiming` or redirect final URL; `DashConfig::allow_scheme_downgrade` opts back in (#4430).

```rust
use broadcast_core::stage::Instant;
use broadcast_net::failures::Failure;
use dash_runtime::client::FailureClass;

let class: FailureClass = client.on_failure(id, Failure::Timeout, now)?;
let deadline: Option<Instant> = client.next_deadline();
```

## Breaking changes and migration

### Time and engine verbs

- Every input takes the clock last as `Stage::feed` does: `on_mpd(bytes, now)`, `on_mpd_failure(failure, now)`, `on_init`/`on_index`/`on_segment(id, bytes, now)`, `on_failure(id, failure, now)`, `retry(id, now)`, `skip(id, now)`, `set_wall_clock(unix, now)`. `DashClient::next_wake` is `next_deadline`.
- `Instant` is `broadcast_core::stage::Instant`, counting nanoseconds; constructors, `ZERO` and arithmetic are unchanged (#4485, #4513). `client::Failure` is deleted; import `broadcast_net::failures::Failure` (#4243).
- Inputs and fields that carried `received`, `sent` or `mono` now carry `Instant`. `ResponseMeta` and `UtcResponse` carry `date: Option<jiff::Timestamp>` and string `etag`/`last_modified`; no `headers` type is public. Read a `Date` with `broadcast_net::http_date::parse_http_date`.

### Limits and configuration

- `DashConfig` and `PullLimits` have no `Default` and are no longer `#[non_exhaustive]`: build literals. `DashClientConfig::new(mpd_url, max_queued_output_bytes, dash, limits)` takes both; `max_queued_output_bytes: NonZeroUsize` stops fetches when the queue fills (#4367).
- `DashConfig` gains `early_retry_cap`, `missing_tail_max`, `rotate_after_failures`, `max_remembered_done`, `forced_resync_min_gap`, `http_ntp_resolution` and `allow_scheme_downgrade`; the old `DEFAULT_*`, `DEFAULT_ISOBMFF_LIMITS` and `UTC_BODY_MAX_BYTES` are deleted (#4388, #4430, #4489, #4583).
- `limits::AddressBounds` (a plain value) is `PlanOptions::new`'s argument and a `DashBounds` field; `PlanOptions` has no `Default`. `DashifIngestLimits`/`DashifIngestConfig` gain `max_buffered_samples` and `max_read_bytes`; both take `broadcast_dash::limits::Limits` (#4489).
- `server::render_mpd_at` and `PeriodDocument::new` take `min_buffer_time`; no library-chosen `MPD@minBufferTime` is written (#4560). `server` and `ingest::session` are behind the new `server` feature, off by default (#4438).

### Types, renames and imports

- `Action`'s ranged fetches carry `Option<broadcast_core::range::ByteRange>`; `broadcast_dash::ByteRange` is `ByteRangeSpec` (#4672). `PresentationEpoch::from_epoch` is removed.
- Re-exports of `broadcast-dash` and `broadcast-net` items are gone: import MPD types and `xs_datetime` from `broadcast_dash`, `http_date` from `broadcast_net`, and `UtcScheme` from `broadcast_dash::utc_timing` (#4560). Runtime modules come from `broadcast_net` (#4403).
- `selection::Policy` is deleted: `select` takes `broadcast_net::abr::Policy` plus `preferred_audio_language` (#4397). Video selection admits a Representation with no `@codecs` and requires every codec entry to match a supported prefix.
- Wire-contract items come from `broadcast_core` (#4485, #4513). Struct-like error variants are `#[non_exhaustive]`: use `..` in patterns and constructors from other crates.

### Contract

- Follows the broadcast-core 0.1 contract: shared error kinds are `#[non_exhaustive]` with `Kind::new(..)`, bit writes past the end are `OutputBufferTooSmall`, `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns `Result`, `Demand` is an enum and damage reports carry `broadcast_core::ids::TrackId` with `with_*` builders.

## Fixed

- **Addressing:** `sidx` with `timescale` 0 is refused through `AddressError::SidxZeroTimescale` (#4318); a zero inflight window is refused (#4702); cross-origin pinning uses RFC 6454 origin equality (#4437).
- **Damage:** one report per damaged segment (#4368); timeline gaps are reported once per bridging and forgotten when a representation's plan no longer carries them (#4373); a failed MPD refresh reports once per run of failures, never for a first MPD that never started; a segment the client gives up on is reported with its number.
- **Ingest:** a track id past the largest id is reported as `TrackDropped` instead of wrapping; a UTC sample's mid-point is exact to the nanosecond; `abort_segment` returns `Result`, so a `Fail` disposition can stop a request.
- **Citations:** the manifest model and `@type="list"` refusal cite ISO/IEC 23009-1:2026 and `private/specs-verified/dash/23009-1-2026/`.

## Full changelog

### Fixed

- A `SegmentTimeline` run whose last segment start does not fit in `@timescale` ticks is a typed `AddressError::Overflow`; it is no longer counted by `len()` while every `get()` past the representable prefix returns `None` (fuzz `dash_address`).
- A `SegmentTimeline` `Pattern` repeat is one run with arithmetic index and time lookup, not one run per segment; `AddressBounds::max_timeline_segments` documents what it bounds. A `@startNumber` near `u64::MAX` is a typed `AddressError::Overflow` at the first unrepresentable number instead of a repeated URL (R10-4, R10-15, #4710).
- A SegmentTemplate or SegmentList with `@k` above 1 (a Segment Sequence) is refused with `Unsupported::SegmentSequence` instead of being addressed as whole Segments of `@duration`.
- Citations and the `@type="list"` refusal point at ISO/IEC 23009-1:2026 and `private/specs-verified/dash/23009-1-2026/`.
- The reported `SegmentTimeline` gaps are forgotten once a representation's plan no longer carries them, so a standing gap in a sliding live window keeps one key instead of adding one per refresh (#4373).
- A damaged media segment reaches the player as exactly one report: the
  streaming MP4 reader's own `DemuxEvent::Damage`, forwarded as it arrived,
  instead of that report plus one derived from the demuxer's degradation
  signal. The report a damaged segment carries is therefore the reader's
  specific kind (e.g. `Resynchronised` for a malformed `moof`) rather than
  `MediaUnitDropped`.

### Breaking

- `PullLimits::validate` refuses `max_inflight_segments == 0` (field `max_inflight_segments`); the window was silently read as 1 (#4702, R6-7).
- `Action`'s ranged fetches carry `byte_range: Option<broadcast_core::range::ByteRange>` (was `broadcast_net::range::ByteSpan`); the serialised form is unchanged. `broadcast_dash::ByteRange` is now `ByteRangeSpec` (#4672).
- `DashClient::next_wake` is `next_deadline`. Every input takes the clock last, as `Stage::feed` does: `on_mpd(bytes, now)`, `on_mpd_with(bytes, meta, now)`, `on_mpd_unchanged(meta, now)`, `on_mpd_failure(failure, now)`, `on_init`/`on_index`/`on_segment(id, bytes, now)`, `on_failure(id, failure, now)`, `on_utc_response(id, response, now)`, `on_utc_failure(id, failure, now)`, `retry(id, now)`, `skip(id, now)`, `set_wall_clock(unix, now)`.
- Follows the broadcast-core 0.1 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
- The DASH-IF ingest session reports a track past the largest track id as `TrackDropped` instead of wrapping; a UTC sample's mid-point is exact to the nanosecond.
- `timing::utc_timing::HTTP_NTP_RESOLUTION` is deleted: `DashTimings` and `DashConfig` gain `http_ntp_resolution`, and `sample_from_body` takes it as its last argument (#4583).
- No `headers` type is in the public API: `ResponseMeta` and `UtcResponse` carry `date: Option<jiff::Timestamp>`, `ResponseMeta::etag`/`last_modified` are `Option<String>` (the header values as sent), their `with_*` setters take those, and `timing::utc_timing::sample_from_date_header` takes a `jiff::Timestamp`. Read a `Date` with `broadcast_net::http_date::parse_http_date`.
- `PresentationEpoch::from_epoch` is removed: it returned its argument.
- `server::render_mpd_at` and `server::PeriodDocument::new` take `min_buffer_time` (after `part_target`); the origin no longer writes a library-chosen `MPD@minBufferTime` (#4560).
- The re-exports of `broadcast-dash` and `broadcast-net` items are gone: `mpd::{descriptors, inherit, model, template}` and the root MPD types, `limits::Limits`, `error::{Limit, MpdError, Unsupported}`, `address::template`, `timing::datetime`, `timing::http_date` and `timing::utc_timing::UtcScheme`. Import them from `broadcast_dash` (`xs_datetime` for `datetime`, `utc_timing::UtcScheme`) and `broadcast_net::http_date` (#4560).
- The addressing and ingest numbers are the caller's: `limits::{MAX_TIMELINE_SEGMENTS, MAX_BASE_CANDIDATES}` and `timing::utc_timing::UTC_BODY_MAX_BYTES` are deleted. `limits::AddressBounds` (a plain value struct) is `PlanOptions::new`'s argument (`PlanOptions` no longer has `Default`) and a field of `DashBounds` with `utc_max_body_bytes`; `TimelineIndex::build`, `PlanInput::new`, `base_candidates`, `representation_candidates` and `sample_from_body` take the bound. `DashifIngestLimits` and `DashifIngestConfig` gain `max_buffered_samples` and `max_read_bytes` (the former `BUFFERED_SAMPLE_CAP` 64 and `MAX_TS_READ` 65 536). Refs #4560.
- `client::Failure` is deleted: the observation is `broadcast_net::failures::Failure`, shared with `hls-runtime`, and is not re-exported here; import it from `broadcast_net` (#4243).
- `server::render_mpd_at` and `server::render_period_document` take the `&broadcast_dash::limits::Limits` they re-parse the MPD they rendered under; `ingest::ManifestGrouping::from_mpd` takes the limits for the Manifest, and `ingest::DashifIngestConfig::new` takes them as its third argument (field `mpd_limits`) (#4489).
- Runtime modules are imported from `broadcast_net` (was `broadcast_common`), a dependency swap only (#4403). The failure counter is `broadcast_net::failures`; `MonoUtc` is `broadcast_net::mono_utc::MonoUtc`.
- `DashConfig` and `PullLimits` have no `Default` and are no longer `#[non_exhaustive]`: build them as struct literals so every field is the caller's. `DashClientConfig::new(mpd_url, max_queued_output_bytes, dash, limits)` takes both. `DashConfig` gains `early_retry_cap`, `missing_tail_max`, `rotate_after_failures`, `max_remembered_done` and `forced_resync_min_gap` (the numbers the engine fixed), validated where zero is meaningless; the `DEFAULT_*` constants, `DEFAULT_ISOBMFF_LIMITS` and `DashifIngestConfig`'s `Default` and `DEFAULT_MAX_*_BYTES` are deleted (#4388, #4489).
- `PullLimits::isobmff_limits` and `DashifIngestConfig::isobmff_limits` carry the ISO BMFF reader's caps (#4377).
- `media-plane` is no longer linked by a client build (#4438): `server` and `ingest::session` (the DASH-IF ingest session) are behind the new `server` feature, off by default.
- `DashClientConfig::new` takes the required `max_queued_output_bytes: NonZeroUsize` (no default): once the queued output reaches it `poll` issues no fetch and `next_wake` is `None` until `next_output` drains it; the queue exceeds it by at most `max_inflight_segments` bodies of `max_segment_bytes`. `DashClient::queued_output_bytes`/`output_backlogged` report it (#4367).
- An `https` MPD no longer makes the client fetch an `http` URL (BaseURL, segment, `Location`, `UTCTiming`, a redirect's final URL): the Representation is dropped with the new `DropCause::SchemeDowngrade`, as HLS and Smooth refuse a downgrade. `DashConfig::allow_scheme_downgrade` (default `false`) opts back in. `Location` and `UTCTiming` references also go through the control-character check (#4430).
- Video selection filters and picks through `broadcast_common::abr::allowed`/`choose_variant`, as HLS and Smooth do: a Representation declaring no `@codecs` is admitted (it cannot be proven unsupported), every codec entry of a Representation must match a `supported_codecs` prefix (not any one), `Some(vec![])` admits only a Representation with no codecs, and a bandwidth tie keeps the first Representation (#4397).
- `selection::Policy` is deleted: `select` takes
  `broadcast_common::abr::Policy` (its codec-prefix limit is now
  `supported_codecs: Option<Vec<String>>`) plus the chosen audio language as a
  separate `preferred_audio_language: Option<&str>` argument.
  `PullLimits::policy` is an `abr::Policy` and `PullLimits` gains
  `preferred_audio_language`.
- The Representation demux drives `transmux::segment_demux::SegmentDemux`:
  the client no longer folds `Mp4Demux` events itself; its sample-encryption
  and skipped-track rules are unchanged (issue #4244).
- `ingest::DashifIngestSession::abort_segment` returns `Result<(), SessionError>`
  (an aborted partial segment is reported and a `Fail` disposition can stop it).
- `client::demux::SegmentStage`'s reader reports are coalesced by kind, and a
  track abandoned mid-segment reaches `Output::TrackSkipped` (it was dropped).
- `Notice::damage` (public) and one report alongside every `Output::Notice`:
  an uninterpreted extension (`EventStream`, `Preselection`,
  `PatchLocation`, low-latency addressing, a `UTCTiming` scheme) is
  `MetadataUninterpreted`/informational, while content that is actually left
  out (encrypted representations, a skipped Period, segments that expired) is
  degraded. The notice still names the structure; the report is what
  `DashClientConfig::damage_policy` decides on.
- A failed MPD refresh is reported (`MetadataSkipped`, `Degraded`) once per
  run of failures, and never for a first MPD that never started a
  presentation.
- A segment the client gives up on — a missing tail, an expired live segment, a
  caller's `skip` — is reported (`MediaUnitDropped`, `Degraded`) with its
  number.
- `SegmentPlan::timeline_boundaries`/`TimelineIndex::boundaries` expose the
  gaps a `SegmentTimeline` declares between two `S` runs; the client reports
  each one it bridges as `TimelineRepaired`/`Degraded`, located at the media
  time the gap covers.
- `broadcast-client`'s DASH matrix states the expected report (kind and
  severity, or "none") for every cell and checks it, including the reports a
  clean run of a source produces.
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- `DashClient::{on_mpd, on_mpd_with, on_mpd_failure, on_failure, on_utc_response, retry_mpd, poll, on_init, on_index, on_segment, retry, skip}`, `set_wall_clock`, `utc_at`, `mono_for_utc`, `next_wake`, `on_mpd_unchanged` and `on_utc_failure`, the `received`/`sent`/`mono` fields of the UTC timing and response-metadata types and their constructors take and carry `broadcast_core::stage::Instant` (the type `broadcast_common::stage::Timestamp` became when `Stage` moved to `broadcast-core`) for the host's monotonic clock reading, not a `broadcast_common::stage::Timestamp`. Migration: import `Instant` from `broadcast_core::stage` (the constructors, `ZERO` and arithmetic are the same) (#4485, #4513).
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.

### Added

- `SegmentTimeline` duration patterns (ISO/IEC 23009-1:2026 5.3.9.6.5): an `S` with `@p`/`@pE` is planned from its `Pattern` (the pattern wraps, as the standard's example G.27 requires), with a negative `@r` and a caller-bounded segment count; `AddressError::{UnknownPattern, PatternEntryOutOfRange}`.
- `AddressError::SidxZeroTimescale`: a `sidx` stating `timescale` 0 (which `isobmff` now carries as read) is refused when its segments are addressed (#4318).
- `server::PresentationEpoch::successor` and `EpochError`: `startNumber`, the presentation start and the media timeline start of a programme that continues another, moved out of multimux; overflow or a regressing numbering is a typed error, never a saturation (#4441).
- `server`: the live-origin engine an HTTP origin serves a dynamic MPD from,
  moved out of `multimux`'s DASH routes (issue #4229) so the origin lives in
  the sans-IO DASH crate rather than the tokio/axum adapter.
  `DashState` (one program's window of closed segments drained through
  `DashState::drain` from the caller's segment log, its track-spec log, its
  `PeriodCursor`, its rendered-MPD cache through `DashState::cached_mpd`/`MpdStamp`),
  `PeriodAnchor`/`PeriodCursor`/`PeriodPlan`/`PeriodRun`/`period_runs`/
  `period_plans` (the Period split at a gap placeholder, at an init generation
  change and at a discontinuity), `render_mpd_at`/`render_period_document`/
  `assemble_mpd`/`PeriodDocument` (the MPD assembly over `broadcast-dash`,
  `DashFlavour::{Standard, LowLatency}`), `select_representable_track` (skips an
  opaque track ahead of a representable one), `DashServing` (the retained
  program lookups a multi-Period MPD needs), `PresentationEpoch` (the
  numbering and presentation start a program continues), `format_iso8601`/
  `publish_time`/`publish_timestamp` (rendered through
  `broadcast_dash::xs_datetime::format_xs_datetime`), `xs_duration_secs`/
  `xs_duration_secs_checked` (`DurationError`), `ASSET_ID_SCHEME`,
  `FIRST_SEGMENT_NUMBER` and `DEFAULT_REPRESENTATION_TRACK`. `start_number`
  spells the `SegmentTemplate@startNumber` a program advertises from its
  epoch, and `PresentationEpoch::of` builds the epoch state from the
  numbers the caller's program already has (never from `first`), so a program
  published under a DVR archive floor or a carried-over numbering keeps its
  own first number. The MPD output is byte-identical to the multimux renderer
  it replaces: `format_iso8601` renders `availabilityStartTime` through
  `broadcast_dash::xs_datetime::format_xs_datetime` unchanged, and every
  multimux DASH golden and end-to-end test passes unchanged.
- `ingest::DashifIngestSession::with_damage_policy` (`DamagePolicy`, default
  reports everything): the ingest session publishes a `Damage` for each skip it
  makes through `SessionEvent::Damage`. Reported: an HLS manifest it ignores, a
  segment that arrives out of order (delivered, flagged), a segment or aborted
  segment body that ends mid box group, a track the init cannot set up or that
  is encrypted, and every damage the segment reader publishes. `SessionError`
  gains `Damage`; a `Fail` disposition stops the request with it. An identical
  header or segment repeat and a re-sent manifest are DASH-IF §6.2.19 restarts
  and report nothing.
- `Output::Damage(broadcast_core::damage::Damage)`: the one report of content
  the reader skipped, altered or truncated, delivered in order with the
  outputs around it. Each degradation the MP4 reader only describes is
  converted to that report (coalesced by kind per segment, with the count kept
  by `FragmentDamaged`), and a report the reader publishes is forwarded
  verbatim. `DashClientConfig::damage_policy` (with `with_damage_policy`)
  decides what a report means: `Report` for everything by default, or `Fail`,
  which ends the presentation with `Fatal(FatalKind::Damage)` carrying the same
  report.

### Changed

- The cross-origin pin uses `broadcast_common::url_ref::same_origin` (RFC 6454 origin equality) instead of its own scheme, host and port comparison (#4437); for the http and https URLs the pin sees the two agree.
- The ingest session's test MPDs render from a summary log, matching the
  packager's new sample-free shape.
- The client demuxes each Representation through one long-lived streaming MP4 stage (`transmux::mp4_demux::Mp4Demux`) that is fed the Initialization Segment once and then each media segment in turn, instead of a fresh whole-input demux of `init ++ segment` per segment. The init is parsed once and no init-plus-segment buffer is allocated per segment; a damaged segment costs only itself, and a segment the reader refuses leaves the following segments playable. The `ingest` session (`DashifIngestSession`) demuxes through the same per-Representation stage. Outputs are unchanged.

---

Published from tag `dash-runtime-v0.8.0`.
