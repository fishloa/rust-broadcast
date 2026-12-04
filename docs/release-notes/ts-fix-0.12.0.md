# ts-fix 0.12.0

_Released 2026-12-04._

### Breaking

- Follows the broadcast-core 1.0 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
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
