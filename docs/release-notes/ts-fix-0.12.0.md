---
status: DRAFT
---

# ts-fix 0.12.0

_Released 2026-12-04._

This release follows 0.9.x. PCR discontinuity detection no longer runs a whole conformance monitor for each packet, the CLI streams its input instead of loading a capture into memory, and `--keep-pids` accepts hexadecimal PIDs. The shared PCR threshold and continuity rules now come from `mpeg-ts` and `dvb-conformance`, and two old whole-capture APIs are removed. This release is breaking for callers of the `pes` and `discontinuity` modules and for imports of the wire traits from `broadcast-common`.

## Highlights

- **Streaming repair.** The binary reads through `mpeg_ts::reader::PacketReader` and writes repaired packets as they are produced, so a multi-gigabyte capture no longer has to fit in memory; output, statistics and the end-of-run line are unchanged (#4401).
- **One PCR discontinuity detector.** Per-PID PCR memory uses `mpeg_ts::pcr::PcrDiscDetector` with the TR 101 290 100 ms limit, replacing a whole `ConformanceMonitor` per packet (#4407, #4541).
- **Shared continuity rules.** The adaptation-field discontinuity mask is `mpeg_ts::ts::AF_DISCONTINUITY`, replacing two private copies in `continuity` and `pcr_honor` (#4247).
- **Hexadecimal PIDs.** `--keep-pids` accepts `0x` values through `Pid::from_str`, in addition to decimal (#4405).

```bash
ts-fix --input input.ts --output output.ts --keep-pids 0x100,0x101
```

## Breaking changes and migration

### Removed whole-capture APIs

The `pes` and `discontinuity` modules are deleted: `pes::reconstruct_access_units`, `pes::AccessUnit`, `discontinuity::detect_pcr_discontinuities` and `discontinuity::PcrDiscontinuity` have no replacement in this crate. `Error::UnalignedInput` and the `mpeg-pes` dependency are gone with them (#4406, #4496). A caller that needs those operations should use the owning crate's streaming API rather than a whole-capture routine.

### Moved contract and shared rules

Import `Parse`, `Serialize`, `len`, `bits`, `error`, `reserved`, `timescale` and `wire` from `broadcast_core`, not `broadcast_common`. Shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)`; a pattern needs `..`. `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns `Result`, `Demand` is an enum and damage tracks are `broadcast_core::ids::TrackId`. `PcrDiscDetector` now comes from `mpeg_ts::pcr`, and indicator rules from `dvb_conformance::rules`.

## Fixed

### CLI and framing

- The input is streamed and repaired packets are written as produced, with unchanged output and statistics (#4401).
- `--keep-pids` parses hexadecimal values as well as decimal (#4405).

### Detection

- PCR discontinuity detection uses one per-PID detector rather than a full monitor per packet (#4407, #4541).
- Both continuity paths share `mpeg_ts::ts::AF_DISCONTINUITY` (#4247).

## Full changelog

## [0.12.0] - 2026-12-04
### Breaking

- Follows the broadcast-core 0.1 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- The `pes` and `discontinuity` modules (`pes::reconstruct_access_units`, `pes::AccessUnit`, `discontinuity::detect_pcr_discontinuities`, `discontinuity::PcrDiscontinuity`), `Error::UnalignedInput` and the `mpeg-pes` dependency: whole-capture APIs with no workspace consumer (#4406, #4496).
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.

### Changed

- `PcrDiscDetector` moved to `mpeg_ts::pcr`; ts-fix imports it and passes the TR 101 290 100 ms limit (#4541).
- `--keep-pids` accepts `0x` hexadecimal as well as decimal, through `Pid::from_str` (#4405).
- PCR-discontinuity detection keeps its own per-PID PCR memory (`mpeg_ts::pcr::PcrDiscDetector`) instead of running a whole `ConformanceMonitor` per packet (#4407, #4541).
- the CLI reads its input through `mpeg_ts::reader::PacketReader` instead of driving `TsResync` by hand (#4401).
- The adaptation-field `discontinuity_indicator` mask is `mpeg_ts::ts::AF_DISCONTINUITY` (now public) in `continuity` and `pcr_honor`, in place of two private copies (#4247).
- The `ts-fix` binary streams its input through `TsResync` and writes repaired packets as they are produced, so a multi-gigabyte capture no longer needs to fit in memory; its output, statistics and end-of-run line are unchanged.

---

Published from tag `ts-fix-v0.12.0`.
