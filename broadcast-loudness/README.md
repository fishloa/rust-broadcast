# broadcast-loudness

[![crates.io](https://img.shields.io/crates/v/broadcast-loudness.svg)](https://crates.io/crates/broadcast-loudness)
[![docs.rs](https://docs.rs/broadcast-loudness/badge.svg)](https://docs.rs/broadcast-loudness)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/License-MIT%20OR%20Apache--2.0-blue.svg)](#msrv-and-licence)

EBU R 128 / ITU-R BS.1770-5 loudness measurement for Rust: K-weighting,
momentary / short-term / integrated loudness (LUFS), loudness range (LU) and
true-peak (dBTP), plus the Chinese NRTA loudness target profiles. The
[crate-root guide](https://docs.rs/broadcast-loudness) has the quickstart, the
`How do I...` task index and the module map.

## Install

```toml
[dependencies]
broadcast-loudness = "0.11"
```

## What it does / what it does not

**Does.** Measures audio the way broadcast loudness standards define it: feed it
PCM samples (f32 / f64, mono / stereo / 5.1 / custom channel weights, sample
rates from 3364 Hz to 768 kHz) and read back loudness and peak numbers. Used by QC tools,
ingest checks, normalisers and compliance probes. `check` / `classify_*` compare
a measurement with the Chinese GY/T targets.

**Does not.**

- No audio decoding or resampling: it takes PCM. Decoding AAC/AC-3/Opus is the
  caller's job.
- It does not normalise or modify audio; it only measures.
- No wire format, so the workspace round-trip invariant does not apply; the EBU
  compliance signals are its equivalent hard gate.
- ATSC A/85 is out of scope. The EBU R 128 normalisation *targets* (-23 LUFS and
  so on) are not encoded as a profile; read the meter and compare yourself.
- GY/T 262-2012 (the Chinese programme-loudness algorithm, based on BS.1770-2)
  and GY/T 263-2012 (meter requirements) are not implemented as such: the crate
  measures with BS.1770-5, which the GY/T 282 / 377 / 379 standards accept within
  a stated 2 dB measurement-device tolerance.
- Tech 3341 true-peak cases 20-23 are checked against the EBU reference WAVs
  when the private fixtures are checked out; Tech 3342 cases 5-6 need real
  programme files and are not exercised.

## Standards supported

| Standard and edition | What you can use | Read / write | Still missing |
|---|---|---|---|
| ITU-R BS.1770-5 (11/2023) | K-weighting (Annex 1; coefficients derived for any sample rate and equal to the tabulated 48 kHz values to floating-point epsilon), channel weights for mono, stereo and 5.1, 400 ms blocks, absolute (-70 LUFS) and relative (-10 LU) gating, true peak by 4x oversampling with a 48-tap polyphase filter (Annex 2) | measure | Weights for layouts beyond 5.1 are given by the caller (`ChannelLayout::Custom`) |
| EBU R 128 v5 (11/2023) | The measurements it mandates: momentary (400 ms), short-term (3 s), integrated loudness, loudness range, true peak | measure | none known (not compared with the text) |
| EBU R 128 v5 (11/2023) | The targets, checked against a measurement: `EBU_R_128` (-23 LUFS +-0.2 LU, true peak at most -1 dBTP with 0.3 dB tolerance) and `EBU_R_128_LIVE` (+-1.0 LU) (recommendations h, i, m) | check | the targets of the supplements for short programmes and streaming (s1, s2; texts not held) |
| EBU Tech 3341 v4 (11/2023) | The minimum-requirement test cases: 1 to 6 and 9 to 12 with synthesised signals, true-peak cases 15 to 19, and cases 20 to 23 against the EBU reference WAVs (private fixtures) all pass | measure | Cases 7, 8, 13 and 14 are not exercised |
| EBU Tech 3342 v4 (11/2023) | Loudness range (relative-gated percentile range); test cases 1 to 4 pass | measure | Cases 5 and 6 need real programme files and are not exercised |
| NRTA GY/T 282-2014 | The profile `GY_T_282_2014`: -24 LKFS +-2 LU, true peak at most -2 dBTP (clauses 4.3, 4.4, 4.6), checked against a measurement; the constants are pinned to the text by unit tests | check | none known (not compared with the text) |
| NRTA GY/T 377-2023 | The profiles `GY_T_377_2023_QUIET` (-24 LKFS +-2 LU, at most -1 dBTP) and `GY_T_377_2023_NOISY` (-15 LKFS +-2 LU, at most -1 dBTP) (clause 5.1 a, c) | check | none known (not compared with the text) |
| NRTA GY/T 379-2023 | Channel monitoring (clauses 9, 10): over-limit at -22 LKFS, M10 and S3 ratios, the Table 1 verdicts (at most 20 % acceptable, at most 40 % over limit, above that severely over limit): `MonitorUnit`, `MonitorVerdict` | check | none known (not compared with the text) |

Editions were checked against the vendored texts in `private/specs-md/`
(`itu_r_bs1770-5_202311_loudness`, `ebu_r128_v5_202311_...`,
`ebu_tech_3341_v4_202311_...`, `ebu_tech_3342_v4_202311_...`, and the
`nrta_gyt_282_2014` / `377_2023` / `379_2023` conversions). GY/T 379's
clause 10 is cited from the English transcription in `private/specs-md-en/`
(`nrta_gyt_379_2023_dtv_audio_loudness_monitoring.en.md`).

## Features

| Feature | Default | Effect |
|---|---|---|
| `std` | yes | Links `std` (and `broadcast-common` / `thiserror` `std`). Off gives `no_std` + `alloc`; math goes through `libm`. |

## Quick start

```rust
use broadcast_loudness::{ChannelLayout, GY_T_282_2014, LoudnessMeter, TruePeakMeter};

// 20 s of a 1 kHz stereo sine at -23 dBFS (EBU Tech 3341 case 1), 48 kHz.
let rate = 48_000_u32;
let amplitude = 10.0_f64.powf(-23.0 / 20.0);
let sine: Vec<f32> = (0..20 * rate as usize)
    .map(|i| {
        let t = i as f64 / f64::from(rate);
        (amplitude * (2.0 * std::f64::consts::PI * 1000.0 * t).sin()) as f32
    })
    .collect();

// Loudness: planar stereo in, LUFS / LU out.
let mut meter = LoudnessMeter::new(rate, ChannelLayout::Stereo).unwrap();
meter.push_stereo_planar_f32(&sine, &sine).unwrap();
meter.finish();
assert!((meter.integrated_lufs() - (-23.0)).abs() <= 0.1);

// True peak (one meter per channel), then check against a national target.
let mut tp = TruePeakMeter::new();
tp.push_f32_slice(&sine).unwrap();
let peak_dbtp = tp.finish();
assert!(peak_dbtp < -22.0 && peak_dbtp > -24.0);

let report = GY_T_282_2014.check_meters(&meter, peak_dbtp);
assert!(report.is_compliant()); // -24 LKFS +-2 LU, <= -2 dBTP
```

Runnable examples: `cargo run -p broadcast-loudness --example measure_loudness`,
`--example measure_true_peak` and `--example compliance_check`. For interleaved or multichannel input use
`push_f32` / `push_f64` instead of `push_stereo_planar_f32`.

## What is implemented

- **`LoudnessMeter`**: `new(sample_rate, ChannelLayout)`, `push_f32` / `push_f64`
  (one slice per channel), `push_stereo_planar_f32`, `finish`, `reset`, then
  `integrated_lufs`, `max_momentary_lufs`, `max_short_term_lufs`,
  `loudness_range`, `frame_count`, `duration_seconds`.
- **`TruePeakMeter`**: per-channel; `push_f32` / `push_f64` and slice forms,
  `finish` (includes a zero-tail flush on a copy, so it is idempotent),
  `current_level` (live O(1) read), `reset`.
- **`ChannelLayout`**: `Mono`, `Stereo`, `Surround51`, `Custom { weights }`.
- **`kfilter`**: `k_weighting_coeffs`, `BiquadCoeffs`, `BiquadState`,
  `apply_biquad` for consumers who want the raw filter.
- **`profile`**: `LoudnessProfile` (`GY_T_282_2014`, `GY_T_377_2023_QUIET`,
  `GY_T_377_2023_NOISY`, `CHINESE_PROFILES`, `EBU_R_128`, `EBU_R_128_LIVE`) with `check` / `check_meters` returning a
  `ProfileReport`; GY/T 379 monitoring helpers (`MONITOR_OVER_LIMIT_LKFS`,
  `over_limit_ratio`, `consecutive_over_limit_ratio`, `classify_ratio`,
  `classify_units`, `ACCEPTABLE_MAX_RATIO`, `OVER_LIMIT_MAX_RATIO`).
- **`Error`**: `Finished`, `ChannelMismatch`, `InvalidSampleRate` (outside
  `MIN_SAMPLE_RATE..=MAX_SAMPLE_RATE`), `NonFiniteSample`, `SampleTooLoud`,
  `InvalidChannelWeights` (custom weights must be finite, non-negative and not
  all zero).

## Design notes

- Streaming and bounded-memory: a `LoudnessMeter` holds 640 000 bytes of
  block history (plus the sliding-window trackers, 3.4 s of `f64`s at the
  sample rate), allocated by `new` and by `clone`. For the first 40 000
  blocks (66 min 40 s at the 100 ms hop) that history is the exact block list,
  and integrated loudness and LRA are identical to 0.6.0 bit for bit. The next
  block folds each list into a fixed 0.01 LU histogram of the same size, once
  (peak 960 000 bytes while folding); pushing allocates nothing else, however
  long the stream (`tests/no_allocation_while_metering.rs`).
- In histogram form, gating is exact at the threshold except when the one
  0.01 LU bin holding a relative-gate threshold contains blocks on both sides
  of it; the crate source (`loudness_meter.rs`) states the bound.
- Samples louder than `LoudnessMeter::max_sample_magnitude` (about +19.8 dBFS
  mono, +16.8 dBFS stereo, +12.2 dBFS 5.1) are rejected: they could carry a
  block past the +30 LKFS top of the histograms.
- Non-finite input is rejected: one NaN would poison the IIR state permanently.
- `no_std` + `alloc`, depends only on `broadcast-core` (plus `thiserror`,
  `libm`); builds for `thumbv7em-none-eabi`.
- Spec enums carry the workspace `name()` + `Display` label pair;
  `#[non_exhaustive]` on `LoudnessProfile`, `ProfileReport` and the enums.
- LKFS and LUFS are the same unit.

## Related crates

Leaf crate: depends only on `broadcast-core`. Consumers that probe live
streams (for example `compliance-probe`) can feed it decoded PCM.

## MSRV and licence

MSRV 1.95.0. Licensed under MIT OR Apache-2.0.
