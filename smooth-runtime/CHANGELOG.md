# Changelog

All notable changes to `smooth-runtime` will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Documentation

- Links between the pages of the documentation stay on docs.rs (#5417).

## [0.7.0] - 2027-01-01
### Fixed

- The origin's manifest no longer moves a chunk's start time while the chunk is listed. After time the source did not deliver, every chunk listed after it changed its start each time an older segment left the window (6 s lost, 5 of 5 later chunks per track), and the start is the chunk's name in the fragment URL, so a player could miss it or fetch it twice. A chunk now always starts at its own segment's first sample. Where the stated durations of a chunk run past the start of the next one, its listed duration ends there instead (`c@d` may be less than the fragment's `trun` sum); a segment that starts at or before the start of the chunk before it (a clock step back) lists no chunk.

### Added

- `SmoothClientConfig::{max_streams, max_chunks, max_inflight_fragments}` (and `SmoothTuning`, each with a `with_*` setter) bound the streams played (8/16/32/64 by profile), the chunks all plans hold (100 000/200 000/800 000/3 200 000) and the fragment fetches outstanding (4/8/16/32; a stream whose first fragment is missing goes first) (#5193). Over a limit the first video and the first audio stream with a playable codec are kept, then the others in manifest order; the rest are left out and reported as one `Damage` (`TrackDropped`, cause `LimitExceeded`). A 291 KB manifest of 1000 streams took 2 GB and started 1000 fetches at once; it takes 17 MiB and 8 streams.
- `SmoothClientConfig::max_copy_lag` (and `SmoothTuning`, `with_max_copy_lag`; 2 minutes on every profile): the most a cached copy of a live manifest may be behind (#5193).

### Changed

- Documentation: the standards table says what of each standard can be used, whether that part is read or written, and what is still missing (#5269).

### Fixed

- The client believes the manifest's `c@t` for a fragment's start time, not the fragment's `tfxd` (MS-SSTR 2.2.4.4, `private/specs-verified/microsoft/isobmff/ms-sstr-tfxd-tfrf.md`), which states the same absolute time. A `tfxd` that differs from the manifest's `c@t` (earlier, later or an hour out) no longer moves the fragment to another time or forces the timeline forward one tick past the last sample: the fragment starts where the manifest lists it and the discrepancy is reported as `TimelineRepaired`. A `tfxd` that differs only by rounding (less than half of one sample's duration from the manifest's `c@t`) is not damage; a `tfxd` beyond `i64` is only reported as a discrepancy, the fragment is not refused. A fragment whose `tfdt` is relative is rebased the same way. After a `Discontinuity` (a restarted live timeline) the samples take the manifest's times too.
- The origin (feature `server`) keeps the media of a segment whose last sample lasts longer than 429 s, more than a fragment can state (#5260). The segment was left out without a word and everything after it moved forward; the next chunk now states its own start.
- A live source that goes back onto times already listed (an encoder set back by 8 s) is marked with one `Output::Discontinuity`, before the first chunk played of the new timeline (#5254). It is still waited out like an old copy, so playback never goes back; it is told from one by its list, which begins with one chunk and grows from there, while a copy is as long as the lists before it. Going back by one chunk only, or an origin that slides its whole list back, still looks like a copy and is not marked.
- A live session holds no more after a day than after its first minutes (#5254). It grew by about 50 bytes for each fragment, 4.3 MB in a day of two streams of 2 s chunks, in the `isobmff` reader; after 1024 fragments of a stream on the embedded profile (65 536 on the others) it reported a `Damage` that was none, which ends the session under a policy that refuses damage.
- A live timeline that restarts at an earlier time (an ordinary encoder restart) is played (#5193). The client kept waiting for the old timeline to go on, with no error. A list that ends before what is planned and names a chunk start time listed before is an older copy from a cache, whatever its age, and is waited out. One that names none, and has gained `max_refresh_misses` chunks, is a restarted timeline: every stream joins its live edge with an `Output::Discontinuity`; a stream that restarts later follows at once. Restarted times that fall on times listed within `max_copy_lag`, or just before them, cannot be told from a copy: playback goes on when they pass the last chunk planned, so after at most `max_copy_lag`. Lists in the past are waited out no longer than that, whatever they say.
- A cached copy of the timeline left at a restart does not pull playback back to it.
- Live playback recovers from fragments that fail for longer than the server's window (#5221). Chunks that had left the manifest were still tried, for about 36 s each, so a client with a 16 s window never played again after 20 s without fragments. A chunk the newest manifest does not list is no longer asked for or retried. Once a list of the usual length lacks it, or `max_refresh_misses` shorter lists in a row do, it is reported (`Dropped::Fragment`) and that stream joins its live edge again, with one `Output::Discontinuity` for all streams. The caller's backoff goes on where it was.
- While one stream's fragments fail, or while it catches up with a long list, the manifest is still refreshed for the others. A manifest that fails, or lacks a stream, in a refresh made while fragments fail does not count towards ending the session or dropping the stream.
- An event that ends while its last fragments fail plays to its end and is `Output::Ended`; it was fatal when the server stayed away. A presentation that was not live at the join is as before.
- A stream whose list is empty at the live join no longer stops the session: the manifest is refreshed, and the stream starts at its live edge once it has a list.
- `SmoothClient::retry` ignores a retry of a fragment that has been given up; it cut the wait of the one after it short. No `Output::Discontinuity` follows another without samples between them.

## [0.6.2] - 2026-12-19

### Changed
- Dependency/epoch bump only (follows broadcast-bitstream, broadcast-net, media-plane, transmux); no functional change.

## [0.6.1] - 2026-12-17
### Documentation

- README, rustdoc and examples use the `for_profile` preset as it is instead of overriding a bound with `NonZero*::MAX`.

## [0.6.0] - 2026-12-08
### Changed

- Technically breaking: `SmoothTuning` is `#[non_exhaustive]`. Build it with `for_profile(profile)` and the `with_*` setters (now `const fn` where the body allows) instead of a struct literal, so a field added later takes its preset value instead of breaking the caller.
- Technically breaking: `SmoothClientConfig::new(manifest_url, isobmff_limits, tuning)` no longer takes the output bound: `SmoothTuning::max_queued_output_bytes` holds it.

### Added

- `SmoothTuning::for_profile` (the preset broadcast-client used to spell, unchanged, plus a 64/64/256/512 MiB output bound) and a `with_*` setter per field.

## [0.5.0] - 2026-12-04
### Breaking

- `SmoothClient::on_manifest`, `on_fragment` and `on_failure` take the clock last (`on_manifest(id, bytes, now)`); `next_deadline` returns `Option<Instant>` (was `Option<u64>` microseconds). `RequestId` and `StreamId` keep their numbers private: `new(n)` and `get()`.
- Follows the broadcast-core 0.1 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
- `SmoothClientConfig::manifest_xml`/`with_manifest_xml` and `SmoothTuning::manifest_xml` are `manifest`/`with_manifest` and hold a `broadcast_smooth::SmoothLimits` (the XML bounds plus the chunk-run and CodecPrivateData bounds) (#4560).
- `SmoothClientConfig::new` takes a `SmoothTuning` (manifest `XmlLimits`, live join distance, the fragment, manifest and refresh give-up counts, held/fragment/plan caps and the refresh clamps); the `DEFAULT_*` constants are deleted and `max_manifest_bytes`/`with_max_manifest_bytes` become `manifest_xml`/`with_manifest_xml` (#4489, #4243).
- Runtime modules are imported from `broadcast_net` (was `broadcast_common`), a dependency swap only (#4403). Its manifest and fragment failure counts use `broadcast_net::failures::Attempts` and `verdict`; the limits are unchanged.
- `server::SmoothOriginConfig::new` takes a `BitrateEstimate`: the advertised `Bitrate` floors, ceilings, bits per pixel and the geometry and audio format assumed when a codec states none are the caller's, not engine constants. #4489
- `SmoothClientConfig::new(manifest_url, max_queued_output_bytes, isobmff_limits)` and `SmoothOriginConfig::new(trunk, segments, tracks, isobmff_limits)` take the ISO BMFF reader's caps from the caller; `client::config::DEFAULT_ISOBMFF_LIMITS` is deleted (#4489).
- `SmoothClientConfig::isobmff_limits` carries the ISO BMFF reader's caps (#4377).
- `media-plane` is no longer linked by a client build (#4438): `server` and its re-exports are behind the new `server` feature, which `std` does not enable.
- `SmoothClientConfig::new` takes the required `max_queued_output_bytes: NonZeroUsize` and `SmoothClientConfig::default` is removed: once the queued output reaches the bound `poll` issues no fetch and `next_deadline` is `None` until `next_output` drains it. `SmoothClient::queued_output_bytes`/`output_backlogged` report it (#4367).
- The client no longer owns retry pacing. A failed fetch emits `Output::Retry(Retry)` (`Retry::Manifest`/`Retry::Fragment`, each with its 1-based `attempt`); the caller waits as long as its own backoff and the server's `Retry-After` ask and hands the value back to `SmoothClient::retry`. Removed: `SmoothClientConfig::backoff`/`jitter_seed` (`with_backoff`, `with_jitter_seed`), `DEFAULT_BACKOFF_STEPS`, `DEFAULT_BACKOFF_CAP`, `DEFAULT_JITTER_SEED`, `FetchFailure::retry_after` and `SmoothError::InvalidBackoff`. `next_deadline` now covers only the live manifest refresh. `broadcast-client` paces Smooth retries with the same backoff arithmetic it uses for HLS and DASH.
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- `SmoothClient::{poll, on_manifest, on_fragment, on_failure}` and the server engine's `manifest` take `broadcast_core::stage::Instant` (the type `broadcast_common::stage::Timestamp` became when `Stage` moved to `broadcast-core`) for the host's monotonic clock reading, not a `broadcast_common::stage::Timestamp`. Migration: import `Instant` from `broadcast_core::stage` (the constructors, `ZERO` and arithmetic are the same) (#4485, #4513).
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.

### Added

- `Dropped::damage` (public) and one report alongside every drop: a manifest
  that failed to fetch or parse, a fragment skipped after its retries, an
  unresolvable fragment URL, a stream that vanished from the manifest, and a
  stream skipped because it is not video/audio or has no quality level. A
  fragment the demuxer already reported is not reported twice.
- A stream timeline that cannot be enumerated on a refresh is reported
  (`TimelineRepaired`) as well as dropped.
- A track that cannot be set up is reported (`TrackDropped`) before the
  session ends with `SmoothError::TrackSetup` — the announcement covers every
  live stream at once, so it cannot go out without it.
- `Output::Damage(broadcast_core::damage::Damage)`: the one report of content
  the reader skipped, altered or truncated, delivered in order before the
  samples around it, including the damage the reader reported while the
  synthetic init was read. `SmoothClientConfig::damage_policy` (with
  `with_damage_policy`) decides what a report means: `Report` for everything by
  default, or `Fail`, which ends the session with `Fatal(SmoothError::Damage)`
  carrying the same report.

### Changed

- The origin's stream names and `StreamIndex@Url` pattern come from `broadcast_smooth::{stream_name, FragmentUrlPattern}`, the same ones `transmux` writes (R4-1, #4697).
- The fragment protection, track-id and `tfxd` probes are `isobmff::smooth::{fragment_state, fragment_track_id, fragment_tfxd}` (moved from `transmux::smooth_fragment`); a 64-bit `moof` of an encrypted fragment is now refused as encrypted instead of failing the fetch (#4418).
- The Smooth fragment demux drives `transmux::segment_demux::SegmentDemux`:
  this crate's own `Mp4Demux` event fold is deleted; the restart after a
  damaged fragment and the track shape the origin and client read are
  unchanged (issue #4244).
- A manifest's protection is read from the parsed `SmoothManifest::protection` instead of a second quick-xml walk, and the codec family uses `broadcast_smooth::FourCc` (#4246). A protected manifest that also fails to parse is now reported as a parse fault rather than as protected.
- The origin packages a fragment through `SmoothPackager::package_track_fragment`
  (now returning a `SegmentOut`) and no longer carries a fragment target
  duration: the packager renders manifests only.
- The client demuxes each fragment on the stream's own `transmux::mp4_demux::Mp4Demux` stage, fed the synthetic init segment once, instead of building `init ++ fragment` and running the whole-input `Fmp4Demux` over it for every fragment: the init is parsed once per stream (a new one only on a quality switch), and a damaged fragment costs only itself (`Dropped::Fragment`) because the stage is rebuilt from the same init and the next fragment demuxes normally. `tfxd` rebasing and the encrypted-fragment probe are unchanged, and so are the samples delivered (`Output::Sample`).
- The origin demuxes the window's segments on one stage per stream too, both when it renders the chunk timeline and when it packages a requested fragment.

### Fixed

- The engine tests no longer assert Retry-After gaps the test harness computed itself; Retry-After pacing belongs to the host and is tested in `broadcast-client` (#4641).
- `SmoothRequest::parse` reads the bitrate and the fragment start only in their canonical decimal spelling; `QualityLevels(+2500000)` and `Fragments(video=00)` are no request (#4622).
- A damaged fragment reaches the player as exactly one report: the streaming
  MP4 reader's own `DemuxEvent::Damage`, with its kind, box and byte offset,
  instead of that report plus a `MediaUnitDropped` one derived from the
  demuxer's degradation signal.
- The client fetches a quality level that carries custom attributes by its expanded request path, never the literal `{CustomAttributes}` placeholder.

## [0.4.0] - 2026-11-22
### Breaking

- Builds against new caret epochs of workspace siblings (`broadcast-common` 13 -> 14, `broadcast-smooth` 0.2 -> 0.3, `media-plane` 0.13 -> 0.14, `transmux` 0.32 -> 0.33). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2) whatever its own API diff, so this release is a major-class bump; consumers must resolve a single copy of each at the jiff 1.0 epoch, and the manifest/fragment types it hands to `media-plane` are those versions' types.

### Tests

- **`codec_family` is pinned by its FourCC groups.** Quality switching is only allowed within one codec family, so a constant answer would let an `avc1` ladder switch to `hvc1` (or `AACL` to `EC-3`) and break the decoder, and the alternate HEVC FourCC would be classified as unknown (audit 22 finding 43, #3011).
- **The 404 predicate, the `ManifestFault` labels and the selector's `Debug` are pinned.** Only 404/410 are "not (yet) there", every fault renders its own label, and a `QualitySelector` still names its type when formatted (audit 22 finding 46, #3014).
- **The origin's fragment lookup, init accessor, prewarm contract and advertised bitrate are pinned.** A fragment is served only at the bitrate the manifest advertises, packaged from its own segment, kept cached while its chunk is still planned, and reported warm only after `prepare`; `init` returns exactly the stored segment and the interleaved ordinal follows the track id (audit 22 finding 45, #3013).
- **The live refresh cadence, miss abandonment and drain/end lifecycle are pinned.** A drained live presentation refreshes after half its last chunk duration clamped to `[refresh_min, refresh_max]`, a stream missing from `max_refresh_misses` refreshes is abandoned while fewer are not, a live 404 schedules an immediate manifest fetch (a 500 or a static failure does not), a static presentation ends after draining and stays ended, a fatal session polls nothing and has no deadline, the held-bytes and fragment-byte caps are checked at their exact value, and the `is_*` accessors and `with_*` setters report what the session and the caller set (audit 22 finding 42, #3010).
- **A live refresh join reports a real gap and never a first-join one.** A refreshed timeline that continues at the known end, overlaps it, or starts a fresh stream is not a discontinuity; only a start past it is, and a zero `DVRWindowLength` keeps the whole timeline (audit 22 finding 44, #3012).

## [0.3.0] - 2026-11-17
### Added
- `SmoothClientConfig::max_held_bytes` (default `DEFAULT_MAX_HELD_BYTES`, 32 MiB, set with `with_max_held_bytes`): fragment bodies are held, across every stream, until all of them have announced their local track id, and an origin that serves one stream nothing usable could make the healthy streams' fragments accumulate without bound. Past the bound the streams that have not announced are abandoned (`Dropped::StreamLost`) so the rest are announced and their held fragments released, and `SmoothError::AnnounceStalled { max }` ends the session when nothing is left to abandon (#2816).
- `SmoothClientConfig::{max_manifest_bytes, max_fragment_bytes, max_plan_len}` (defaults `DEFAULT_MAX_MANIFEST_BYTES` 4 MiB, `DEFAULT_MAX_FRAGMENT_BYTES` 16 MiB, `DEFAULT_MAX_PLAN_LEN` 10 000, set with the matching `with_*` setters), so a remote origin cannot exhaust memory through the manifest, a fragment body, or a live refresh that appends chunks faster than they are fetched (#2823):
  - a manifest body past `max_manifest_bytes` is the new `ManifestFault::TooLarge`, retried and then fatal like any other manifest fault, and `max_manifest_bytes` is the document bound the manifest parser is given;
  - a fragment body past `max_fragment_bytes` ends the session with the new `SmoothError::FragmentTooLarge { stream, bytes, max }`;
  - a stream's plan past `max_plan_len` after a refresh drops its oldest chunks and reports `Output::Discontinuity`.
  `broadcast-client` reports `SmoothError::FragmentTooLarge` as `ErrorKind::SegmentFetchFailed { status: None }`.

### Fixed
- A fragment URL resolved from the manifest's `Url` template must now be an `http`/`https` URL reached without an `https`-to-`http` downgrade (`broadcast_common::url_ref::resolve_http`): a template naming `file:`, `ftp:` or downgrading the connection is `Dropped::FragmentUrl` and is never requested, instead of becoming a fetch the host performs (#2853).


## [0.2.0] - 2026-11-15
### Changed
- BREAKING: `client::FetchFailure::retry_after_us: u64` is `retry_after: core::time::Duration`, the server's `Retry-After` wait as a span rather than a raw microsecond count (RFC 9110 §10.2.3) (#2731).
- BREAKING: `error::SmoothError` no longer implements `Eq` (it keeps `PartialEq`), because its `InvalidBackoff` payload no longer does: `InvalidBackoff` carries a NaN growth factor, which is not equal to itself (broadcast-common #2725). Nothing compared `SmoothError` values for a total order.
- BREAKING: `client::FetchFailure::status`, `client::Dropped::Fragment::status` and `error::SmoothError::Fragment::status` are `Option<http::StatusCode>` (was `Option<u16>`), so a host reports a refused fetch with the status it already holds (#2692).
- Adopts `transmux::smooth_fragment::fragment_track_id`'s `TrackId` return (transmux #2647): a stream's discovered local track id is held as a `TrackId` end to end rather than a raw integer. No public API change.
- BREAKING: `SmoothError::InvalidBackoff(broadcast_common::backoff::InvalidBackoff)`: a config whose retry cap or steps a `RetrySchedule` refuses (a cap above `broadcast_common::backoff::MAX_FLOOR`) makes `SmoothClient::new` fail at construction, and its first output is that `Output::Fatal`, instead of the client panicking or repairing the schedule. Match the variant to surface the config error (#2701).
- BREAKING: `client::SYNTHETIC_MOVIE_TIMESCALE` is a `Timescale`; the client reads each stream's `Timescale` from the manifest (a stream or manifest with a zero `TimeScale` is refused by `broadcast-smooth` at parse, so the client no longer skips such streams) (#2657).
- BREAKING: every `now` the client engine takes is a `broadcast_common::stage::Timestamp` (`poll`, `on_manifest`, `on_fragment`, `on_failure`), the clock type the server engine already takes.
- BREAKING: `SmoothConfig`'s `backoff_ms: Vec<u64>` and `backoff_cap_ms: u64` are one `backoff: broadcast_common::backoff::BackoffSteps` (`with_backoff`), and `refresh_min_us`/`refresh_max_us` are `refresh_min`/`refresh_max: Duration` (`with_refresh_min`/`with_refresh_max`); `DEFAULT_BACKOFF_MS`/`DEFAULT_BACKOFF_CAP_MS` become `DEFAULT_BACKOFF_STEPS`/`DEFAULT_BACKOFF_CAP` and `DEFAULT_REFRESH_MIN_US`/`DEFAULT_REFRESH_MAX_US` become `DEFAULT_REFRESH_MIN`/`DEFAULT_REFRESH_MAX`.
- BREAKING: `SmoothConfig` is `SmoothClientConfig`, matching `RtspClientConfig`/`RtmpClientConfig`/`HlsClientConfig`. Migration: every `SmoothConfig` becomes `SmoothClientConfig` with the same fields and `with_*` setters.
- BREAKING: `SmoothClient::new(manifest_url, config)` is `SmoothClient::new(config)`: the manifest URL is `SmoothClientConfig::manifest_url`, set with the new `SmoothClientConfig::new(manifest_url: impl Into<String>)` (the same shape as `HlsClientConfig::new`/`DashClientConfig::new`) or `with_manifest_url(Url)`. Migration: `SmoothClient::new(url, SmoothClientConfig::default().with_x(..))` -> `SmoothClient::new(SmoothClientConfig::new(url.as_str()).with_x(..))`, or `.with_manifest_url(url)` for a `Url` already parsed.

## [0.1.0] - 2026-11-14
Initial release: sans-IO Smooth Streaming (MS-SSTR) client and origin engines over
`broadcast-smooth`, replacing the two diverged pull clients that lived in `broadcast-client` and
`multimux` (#2370) and adding the live origin (#2453).

### Added
- `SmoothClient`: manifest fetch and live refresh, retry paced by `broadcast_common::backoff::RetrySchedule` and never shorter than the server's `Retry-After` (`FetchFailure::retry_after_us`, RFC 9110 §10.2.3), protection refusal, stream and quality selection, chunk plans, fragment URLs, first-fragment track-id discovery, synthetic init segments, `tfxd` timestamp rebasing, the encrypted-fragment probe, live join look-ahead inside the DVR window, and discontinuities. `select_video_quality(index)` switches the first video stream's `QualityLevel` within one codec family (H264/AVC1, H265/HEVC) and re-announces the tracks once with `Output::TracksChanged`. A `TimeScale="0"` stream is skipped (`SmoothError::NoUsableStream` when none is left), an un-enumerable chunk timeline ends the session with `SmoothError::Timeline`, and a fragment whose `tfxd` time overflows is `Dropped::Fragment`. Relative URLs resolve through `broadcast_common::url_ref`.
- `SmoothConfig` (`#[non_exhaustive]`): start from `SmoothConfig::default()` and set what differs with `with_live_join_fragments`, `with_max_fragment_failures`, `with_max_manifest_failures`, `with_max_refresh_misses`, `with_backoff_ms`, `with_backoff_cap_ms`, `with_jitter_seed`, `with_refresh_min_us`, `with_refresh_max_us` and `with_video_quality`.
- `server::SmoothOrigin` (feature `std`): the live origin engine, built from `SmoothOriginConfig::new(trunk, segments, tracks)` (`#[non_exhaustive]`; all three parts are required). Over a `media_plane::Trunk` it renders the client Manifest through `broadcast_smooth::SmoothManifest::live(..)`/`to_xml` and resolves `SmoothRequest::Fragment` to re-muxed fragment bytes, answering `EgressResponse::Ready`/`Await`/`BadRequest`/`NotFound` without I/O or a clock read; a start time the window does not hold is `NotFound`. Codec parameters come from `transmux::resolve_codec`. Its plan (chunk timelines plus the rendered Manifest) is cached by init-segment generation, track set and window, built once for concurrent misses; `ServedEgress::is_warm`/`prepare` let a host run a miss's packaging on a thread of its choosing (#2522).
- `SmoothOrigin::stream_keys`/`fragments` and `SmoothRequest::parse`: the streams a manifest advertises and the `QualityLevels(BITRATE)/Fragments(KIND=START)` request grammar; a second stream of a kind is named `TYPE_N`, as the packager names it.
