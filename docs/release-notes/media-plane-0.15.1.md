# media-plane 0.15.1

_Released 2026-12-05._

## Upgrading

These changes can stop code that uses the named items from compiling. They ship in a patch release; adjust the call sites listed:

- Pacing, publish-queue and segmenter-timeline clocks come from the caller's `broadcast_core::stage::Instant`: `StreamingFileSession` uses the `Stage::feed` now, `IngestDriver::now` carries it to segmenters, and `next_due` returns a stage instant. `WallClock` is deleted. A new `deadlines` guard rejects unreviewed host-clock reads in this crate and `dvb-ci-runtime`; the one blocking `SegmentWriter::publish_segment` wait is documented and allowlisted (#4801).

## Changes

### Added

- `for_profile(Profile)` presets and a typed `with_*` setter per field on `TrunkLimits`, `SegmenterLimits`, `AudioFollowerLimits`, `PublishQueueLimits`, `HeldLimits`, `TsSessionLimits` and `FileStreamLimits` (which also takes the Matroska stage's `MatroskaDemuxConfig`), and `IngestConfig::for_profile(profile, handshake)` with `with_handshake`. Every preset number is a documented constant; `Embedded` values are measured over the Embedded paths against the 256 MiB budget (#4834).
- `TrunkConfig` and `IngestConfig` derive `PartialEq` and `Eq` (#4766).

### Changed

- Copied `nz` and `timescale` test helpers now use `test_harness::values`; the `one_test_helper_home` guard pins the one home (#4794).
- The `ts_hls` codec gate keeps refusing HEVC: `TsHlsRejection::Hevc` now names the fMP4 route (LL-HLS or CMAF HLS) and cites `private/specs-verified/hls/apple/hls-authoring-spec.md` section 1.5. AV1 stays refused (#4837).
- `HeldLimits::bytes` on Embedded and Device is 64 MiB (was 8 and 32 MiB), enough to hold one 4K access unit before the programme is announced (#4809).
- The held-media preset is one `UNIT_BYTES_4K` value, not a select over four equal values (#4809).
- `SegmenterLimits::for_profile` IDR hold is 64 MiB on every profile (was 4/16/32/64 MiB) and `FileStreamLimits::for_profile` start window is 64 MiB (was 4/16/16/16 MiB), so a 4K file stream never stalls on a small profile (#4809).
- Embedded preset values are measured where the harness exercises them and reasoned elsewhere; see `docs/presets/EMBEDDED-MEASUREMENTS.md` (#4834).
- Technically breaking: Pacing, publish-queue and segmenter-timeline clocks come from the caller's `broadcast_core::stage::Instant`: `StreamingFileSession` uses the `Stage::feed` now, `IngestDriver::now` carries it to segmenters, and `next_due` returns a stage instant. `WallClock` is deleted. A new `deadlines` guard rejects unreviewed host-clock reads in this crate and `dvb-ci-runtime`; the one blocking `SegmentWriter::publish_segment` wait is documented and allowlisted (#4801).
