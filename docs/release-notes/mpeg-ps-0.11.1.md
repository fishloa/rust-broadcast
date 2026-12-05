# mpeg-ps 0.11.1

_Released 2026-12-05._

### Added

- `PsLimits::for_profile` sizes the held-PES bound by `broadcast_core::Profile`, with the 16-bit `PES_packet_length` maximum in every profile; `with_max_pes_bytes` replaces it (#4766).

### Changed

- `PsLimits::for_profile` uses the one named `PES_CAP` value, `MAX_PES_BYTES`, instead of four identical per-profile constants (behaviour unchanged) (#4809).
- Embedded preset values are measured where the harness exercises them and reasoned elsewhere; see `docs/presets/EMBEDDED-MEASUREMENTS.md` (#4834).

---

Published from tag `mpeg-ps-v0.11.1`.
