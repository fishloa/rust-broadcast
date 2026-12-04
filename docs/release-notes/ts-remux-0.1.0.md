---
status: DRAFT
---

# ts-remux 0.1.0

_Released 2026-12-04._

This is the first release of `ts-remux`; there is no earlier published version to migrate from, so this release is not breaking for any caller. It introduces a sans-IO MPEG-2 TS remultiplexer that takes N inputs, each an SPTS or an MPTS, and produces one constant-bitrate MPTS. The library emits packets, damage and events through the shared `Stage` contract, and the `ts-remux` binary is behind the `cli` feature. Every bound, including the SI gate and the section queue, and every input's overload policy is supplied by the caller.

## Highlights

- **Many inputs to one MPTS.** Programme selection per input, an injective output PID and programme-number map with caller overrides, and reserved SI PIDs that are never allocated. The scheduler places output slot `n` at an exact rational time and pads with null packets to the stated bitrate (#4541).
- **Regenerated SI, forwarded where useful.** PAT, PMT, CAT and SDT are rebuilt with `dvb-si` builders; every PID-bearing descriptor is rewritten through its typed form. EIT actual is forwarded with its identity fields rewritten and the CRC resealed; TDT and TOT come from one nominated input; ECM and EMM PIDs are remapped with the payload untouched.
- **PCRs follow output slots.** Each output PCR is `slot_pcr(s) + K` with a per-PID offset fixed at first emission, or re-fixed with a discontinuity after a flagged input seam or confirmed jump. Input times between PCRs are interpolated by input position, so output does not depend on how the caller chunked the data.
- **Damage and policy are explicit.** No library sets a limit or chooses an overload policy: `RemuxLimits` is a caller-built literal, and each input chooses `Backpressure`, `DropNewest` or `DisconnectInput`. Every drop, limit hit and repair is typed damage. The scheduler's refused-section list is bounded by `SiMuxLimits`.

```rust
use ts_remux::Remux;

let mut remux = Remux::new(config)?;
```

Consumers new to it should read the `RemuxLimits` fields and choose their own numbers; nothing in the crate supplies a default bound.

## Fixed

No fixes: this is the first published version.

## Full changelog

## [0.1.0] - 2026-12-04
### Changed

- The output scheduler keeps one refused section (`SiMuxLimits`).

This crate has never been published: there is no earlier release to migrate from, so nothing here is a breaking change for a caller, and the entries record how the first release came to be what it is.

- Follows the broadcast-core 0.1 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
- `Stage::on_deadline` returns a `Result`.
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.

### Added

- First version (#4541): a sans-IO MPEG-2 TS remultiplexer. N inputs (SPTS or MPTS) to one constant-bitrate MPTS: programme selection, an injective PID and programme-number map with caller overrides, PAT/PMT/CAT/SDT regenerated through `dvb-si`, every PID-bearing descriptor rewritten through its typed form, EIT actual forwarded with its identity fields rewritten and the CRC resealed, TDT/TOT from one nominated input, ECM/EMM PIDs remapped, null padding to the stated rate and every PCR recomputed from the output slot. `Remux` implements `broadcast_core::stage::Stage`; every limit (including `RemuxLimits::max_report_keys`) and the per-input overload policy are the caller's. The `ts-remux` binary is behind `cli`.

---

Published from tag `ts-remux-v0.1.0`.
