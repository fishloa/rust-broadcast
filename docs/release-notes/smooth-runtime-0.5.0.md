# smooth-runtime 0.5.0

_Released 2026-12-04._

This release moves Smooth retry decisions and damage reporting to callers, and shares the manifest name and URL grammar with the writer. It follows smooth-runtime 0.4.0 and joins the broadcast-core 0.1 contract. It is a breaking release: constructors take new required bounds, retry pacing is emitted rather than scheduled internally, and output backpressure and clock types changed.

## Highlights

- A failed fetch produces `Output::Retry(Retry)` with its one-based attempt; the caller waits as long as its own backoff and `Retry-After` require and passes the value to `SmoothClient::retry`. `next_deadline` now covers only the live manifest refresh (#4641).
- A drop reports why it happened: a manifest that failed to fetch or parse, a fragment skipped after retries, an unresolvable URL, a stream that vanished and a stream skipped as neither video nor audio. One report also covers a timeline that cannot be enumerated on refresh, and every reader-damaged fragment produces `Output::Damage` (#4246).
- Each fragment is demuxed on the stream's own long-lived `Mp4Demux` stage, fed the synthetic init once; a damaged fragment costs only itself and the next fragment demuxes normally. The origin uses one stage per stream too (issue #4244).
- The origin takes stream names and `StreamIndex@Url` patterns from `broadcast_smooth::{stream_name, FragmentUrlPattern}` and fetches a level with custom attributes by its expanded path, never a literal `{CustomAttributes}` (R4-1, #4697).
- A 64-bit `moof` on an encrypted fragment is now classified as encrypted instead of failing the fetch, and the protection, track-id and `tfxd` probes come from `isobmff::smooth` (#4418).
- Smooth request paths read only canonical decimal spellings, so `QualityLevels(+2500000)` and `Fragments(video=00)` are no request (#4622).

```rust
use broadcast_core::stage::Instant;
use smooth_runtime::client::{Output, Retry};

match client.next_output() {
    Some(Output::Retry(retry)) => {
        let _: Retry = retry;
        client.retry(retry);
    }
    Some(Output::Damage(damage)) => {
        let _ = damage;
    }
    None => {}
}
let deadline: Option<Instant> = client.next_deadline();
```

## Breaking changes and migration

### Time and engine verbs

- `SmoothClient::on_manifest`, `on_fragment` and `on_failure` take the clock last (`on_manifest(id, bytes, now)`), and `next_deadline` returns `Option<Instant>` instead of `Option<u64>` microseconds. `RequestId` and `StreamId` keep their numbers private: `new(n)` and `get()`.
- `Instant` is `broadcast_core::stage::Instant` (#4485, #4513). Wire-contract items come from `broadcast_core`, not `broadcast_common`.

### Limits and construction

- `SmoothClientConfig::new` takes a `SmoothTuning`, which supplies manifest bounds, live join distance, give-up counts and held/fragment/plan caps; `DEFAULT_*` constants are deleted (#4489, #4243).
- `SmoothClientConfig::manifest_xml`/`with_manifest_xml` and `SmoothTuning::manifest_xml` become `manifest`/`with_manifest` over `broadcast_smooth::SmoothLimits` (#4560).
- `SmoothClientConfig::new(manifest_url, max_queued_output_bytes, isobmff_limits)` and `SmoothOriginConfig::new(trunk, segments, tracks, isobmff_limits)` take the reader bounds from the caller (#4377, #4489). `max_queued_output_bytes: NonZeroUsize` stops fetches until `next_output` drains; `SmoothClientConfig::default` is removed (#4367).
- `server::SmoothOriginConfig::new` takes a `BitrateEstimate`: advertised floors, ceilings, bits per pixel and assumed geometry and audio format are caller-owned (#4489).
- `server` and its re-exports are behind the new `server` feature; `std` alone no longer links `media-plane` (#4438).

### Failure handling

- The client no longer owns retry pacing. Removed: `SmoothClientConfig::backoff`/`jitter_seed`, `FetchFailure::retry_after`, `SmoothError::InvalidBackoff`, `DEFAULT_BACKOFF_STEPS`, `DEFAULT_BACKOFF_CAP` and `DEFAULT_JITTER_SEED`. Handle `Output::Retry` and report the chosen wait through `SmoothClient::retry`.
- Manifest and fragment failure counts use `broadcast_net::failures::Attempts` and `verdict`; runtime modules come from `broadcast_net`, not `broadcast_common` (#4403, #4243).

### Contract

- Follows the broadcast-core 0.1 contract: shared error kinds are `#[non_exhaustive]` with `Kind::new(..)`, bit writes past the end are `OutputBufferTooSmall`, `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns `Result`, `Demand` is an enum and damage reports carry `broadcast_core::ids::TrackId` with `with_*` builders. Struct-like error variants are `#[non_exhaustive]`: use `..` in patterns and constructors from other crates.

## Fixed

- **Damage:** a damaged fragment is reported once, with the streaming reader's kind, box and byte offset, instead of adding a second `MediaUnitDropped` report; a track that cannot be set up is reported before the session ends with `TrackSetup`; manifest and timeline failures are reported as drops (#4246).
- **Requests and protection:** canonical decimal request spellings only (#4622); expanded custom-attribute paths are fetched (#4697); 64-bit `moof` encrypted fragments are classified correctly (#4418).
- **Test ownership:** engine tests no longer assert Retry-After gaps computed by the test harness; pacing is tested through the public `broadcast-client` `Session` (#4641).

## Full changelog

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

---

Published from tag `smooth-runtime-v0.5.0`.
