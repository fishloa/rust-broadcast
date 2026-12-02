# Changelog

## [Unreleased]

### Breaking

- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.

### Added

- First version (#4541): a sans-IO MPEG-2 TS remultiplexer. N inputs (SPTS or MPTS) to one constant-bitrate MPTS: programme selection, an injective PID and programme-number map with caller overrides, PAT/PMT/CAT/SDT regenerated through `dvb-si`, every PID-bearing descriptor rewritten through its typed form, EIT actual forwarded with its identity fields rewritten and the CRC resealed, TDT/TOT from one nominated input, ECM/EMM PIDs remapped, null padding to the stated rate and every PCR recomputed from the output slot. `Remux` implements `broadcast_core::stage::Stage`; every limit (including `RemuxLimits::max_report_keys`) and the per-input overload policy are the caller's. The `ts-remux` binary is behind `cli`.
