# Changelog

## [Unreleased]

### Documentation

- Links between the pages of the documentation stay on docs.rs (#5417).

## [0.2.3] - 2027-01-01
### Changed

- Documentation: the standards table says what of each standard can be used, whether it is read or written, and what is still missing (#5269).

### Fixed

- A forwarded packet keeps its `transport_priority` bit; the rewritten header wrote it as 0 (#5284).
- A closed output pipe (`ts-remux ... | head`) ends the tool quietly with success instead of panicking in `println!`, through `broadcast_common::cli_pipe::quiet_on_closed_pipe` (#5277).

## [0.2.2] - 2026-12-19
### Changed

- The input timeline is now `mpeg_ts::pcr::PcrTimeline::new_confirming` instead of a private copy: anchoring, 42-bit unwrap, the confirmation of an unflagged PCR jump (held back until the next PCR carries on from it; a lone outlier is ignored) and the time of each PCR all come from `mpeg-ts`, and `ts-remux` only maps a PCR time to an output tick and interpolates the packets between two PCRs. Output is byte-identical (#5021).

## [0.2.1] - 2026-12-17
### Changed

- Technically breaking: `ConfigError::Programmes(usize)` is removed. A large `max_programmes` is no longer a configuration error because regenerated PATs may span sections.

### Fixed

- An unflagged backward PCR step of 100 ms or less is now counted and reported as an unflagged PCR jump (#4902), like a larger one; the timeline already took any non-forward step as a re-anchor candidate. Requires `mpeg-ts` 0.12.1, which carries the signed 2.3b predicate.
- A CAT whose bytes change without a version bump is accepted: the collector restarts for that section set instead of ignoring the conflicting section.
- Multi-section input PATs are collected as complete section sets too: a version change swaps the programme map only when all sections arrive, so no programme is briefly removed or remapped.
- Input CATs are collected as complete section sets before routing or regeneration, so a multi-section CAT keeps every descriptor/EMM PID and a repeated cycle no longer bumps the output version. When a split CAT disappears, every old section is removed.
- Regenerated PATs and CATs longer than one section are split at program/descriptor boundaries, numbered as one sub-table and all scheduled; a `max_programmes` above 253 is no longer a configuration error. A PMT over the H.222.0 cap remains a typed `Unbuildable`.

## [0.2.0] - 2026-12-08
### Changed

- Technically breaking: `RemuxLimits` is `#[non_exhaustive]`. Build it with `for_profile(profile)` and the `with_*` setters (now `const fn` where the body allows) instead of a struct literal, so a field added later takes its preset value instead of breaking the caller.
- Technically breaking: `RemuxLimits::si_mux` (a `dvb_si::mux::SiMuxLimits`) and `RemuxLimits::profile` are added, so the output scheduler and the input SI demultiplexers start from the caller's profile.

## [0.1.1] - 2026-12-05

### Added

- `RemuxLimits::for_profile` sizes every remux bound by `broadcast_core::Profile`, with a typed setter per field and a reason on each preset constant. Headend carries the production 65 536 queued packets, 65 536 section gate keys and 2048 report keys; the CLI's `DEFAULT_MAX_DISPLACEMENT_MS` is renamed to a plain named constant (#4766).

### Changed

- Copied `nz` and `timescale` test helpers now use `test_harness::values`; the `one_test_helper_home` guard pins the one home (#4794).
- Embedded preset values are measured where the harness exercises them and reasoned elsewhere; see `docs/presets/EMBEDDED-MEASUREMENTS.md` (#4834).
- Technically breaking: `config::InputId` keeps its number private: build it with `new` and read it with `get` (#4800).

## [0.1.0] - 2026-12-04
### Changed

- The output scheduler keeps one refused section (`SiMuxLimits`).

This crate has never been published: there is no earlier release to migrate from, so nothing here is a breaking change for a caller, and the entries record how the first release came to be what it is.

- Follows the broadcast-core 0.1 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
- `Stage::on_deadline` returns a `Result`.
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.

### Added

- First version (#4541): a sans-IO MPEG-2 TS remultiplexer. N inputs (SPTS or MPTS) to one constant-bitrate MPTS: programme selection, an injective PID and programme-number map with caller overrides, PAT/PMT/CAT/SDT regenerated through `dvb-si`, every PID-bearing descriptor rewritten through its typed form, EIT actual forwarded with its identity fields rewritten and the CRC resealed, TDT/TOT from one nominated input, ECM/EMM PIDs remapped, null padding to the stated rate and every PCR recomputed from the output slot. `Remux` implements `broadcast_core::stage::Stage`; every limit (including `RemuxLimits::max_report_keys`) and the per-input overload policy are the caller's. The `ts-remux` binary is behind `cli`.
