# broadcast-loudness 0.11.1

_Released 2027-01-01._

The crate now ships the EBU R 128-2023 profiles so a QC check can judge a programme against the tolerance the recommendation allows (#5284).

## New

- `EBU_R_128` (`-23.0 LUFS` plus or minus 0.2 LU, true peak at or below -1 dBTP with the 0.3 dB measurement tolerance) and `EBU_R_128_LIVE` (plus or minus 1.0 LU), with `EBU_PROFILES`.
- `LoudnessProfile::true_peak_tolerance_db`: the measurement tolerance of the true-peak limit (0 for the Chinese profiles, so they judge as before).

Short-form and streaming variants of the recommendation are not modelled yet.

## Upgrading

Nothing to do. Existing profiles keep their tolerances.

---

Published from tag `broadcast-loudness-v0.11.1`.
