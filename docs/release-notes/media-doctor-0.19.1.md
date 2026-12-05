# media-doctor 0.19.1

_Released 2026-12-05._

### Changed

- Copied `nz` and `timescale` test helpers now use `test_harness::values`; the `one_test_helper_home` guard pins the one home (#4794).
- `payload::PLUGINS` and `st0601::St0601Decoder` are crate-private, and the duplicated TS-PES test packet helper has one home. Every limit and config preset keeps its typed `with_*` setter (#4795).

- The HLS oracle test fails when `REQUIRE_MSV=1` and `mediastreamvalidator` is absent, so CI's macOS job cannot pass by skipping every case (#4793).
- Embedded preset values are measured where the harness exercises them and reasoned elsewhere; see `docs/presets/EMBEDDED-MEASUREMENTS.md` (#4834).

### Added

- `WatchLimits::for_profile` and `MetricsServerConfig::for_profile` replace the hand-picked watch and metrics numbers; `watch` now uses the `Headend` preset, raising the conformance and SCTE-35 key caps from 1024 to 2048 while keeping the 65 536 SI gate capacity, and the metrics endpoint takes 128 connections, a 10 s deadline and a 100 ms accept pause when the two flags are absent. MP4 reads use the `isobmff` Headend preset instead of unbounded count fields, and the HLS parse bounds are finite (#4560, #4766).

### Added

- The `motion-imagery-metadata` feature restores `check --plugin motion-imagery-metadata` and the `st0601` plug-in. It reads each data-track sample through transmux's lazy `Sample::misb()` typed view, so the workspace no longer depends on the third-party `misb` crate directly (#4266).

---

Published from tag `media-doctor-v0.19.1`.
