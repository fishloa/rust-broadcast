//! Loudness and true-peak measurement as ITU-R BS.1770-5 (11/2023) and EBU
//! R 128 v5 define it, with the Chinese NRTA GY/T loudness targets.
//!
//! Feed PCM samples (f32 or f64; mono, stereo, 5.1 or custom channel
//! weights; any sample rate from [`MIN_SAMPLE_RATE`] to [`MAX_SAMPLE_RATE`])
//! to a [`LoudnessMeter`] and read back momentary, short-term and gated
//! integrated loudness in LUFS and the loudness range in LU (EBU Tech 3342
//! v4); feed each channel to a [`TruePeakMeter`] for true peak in dBTP
//! (BS.1770-5 Annex 2). The K-weighting filter is derived for the given rate
//! by a bilinear transform and matches the BS.1770-5 Annex 1 coefficients at
//! 48 kHz. The meter is verified against the EBU Tech 3341 v4 compliance
//! signals, which stand in for the workspace's round-trip invariant since
//! there is no wire format. A measurement can be checked against GY/T
//! 282-2014 and GY/T 377-2023, and a channel monitored as GY/T 379-2023
//! describes; the EBU R 128 targets themselves are left to the caller.
//!
//! It depends only on `broadcast-core`. It does not decode, resample or
//! normalise audio; `compliance-probe` and QC tools build on it. Memory is
//! bounded, and a non-finite sample or an unsupported rate is a typed error
//! rather than a NaN result. `no_std` + `alloc` without `std`.
//!
//! # Quickstart
//!
//! Measure 20 s of a -23 dBFS stereo sine (EBU Tech 3341 case 1) and check it
//! against GY/T 282-2014:
//!
//! ```rust
//! use broadcast_loudness::{ChannelLayout, GY_T_282_2014, LoudnessMeter, TruePeakMeter};
//!
//! let rate = 48_000_u32;
//! let amplitude = 10.0_f64.powf(-23.0 / 20.0);
//! let sine: Vec<f32> = (0..20 * rate as usize)
//!     .map(|i| {
//!         let t = i as f64 / f64::from(rate);
//!         (amplitude * (2.0 * std::f64::consts::PI * 1000.0 * t).sin()) as f32
//!     })
//!     .collect();
//!
//! let mut meter = LoudnessMeter::new(rate, ChannelLayout::Stereo).unwrap();
//! meter.push_stereo_planar_f32(&sine, &sine).unwrap();
//! meter.finish();
//! assert!((meter.integrated_lufs() - (-23.0)).abs() <= 0.1);
//!
//! let mut tp = TruePeakMeter::new();
//! tp.push_f32_slice(&sine).unwrap();
//! let peak_dbtp = tp.finish();
//! assert!(GY_T_282_2014.check_meters(&meter, peak_dbtp).is_compliant());
//! ```
//!
//! # How do I...
//!
//! - Measure integrated, momentary and short-term loudness and the loudness
//!   range of a stereo signal: [`LoudnessMeter`],
//!   [`LoudnessMeter::push_stereo_planar_f32`],
//!   [`LoudnessMeter::loudness_range`], `examples/measure_loudness.rs`.
//! - Measure true peak per channel: [`TruePeakMeter`],
//!   [`TruePeakMeter::push_f64`], `examples/measure_true_peak.rs`.
//! - Measure 5.1 or any interleaved multichannel input, one frame at a time:
//!   [`ChannelLayout`], [`LoudnessMeter::push_f32`],
//!   `examples/compliance_check.rs`.
//! - Check a programme against an EBU R 128 or GY/T loudness target:
//!   [`LoudnessProfile::check_meters`], [`EBU_R_128`],
//!   [`CHINESE_PROFILES`], [`ProfileReport`],
//!   `examples/compliance_check.rs`.
//! - Classify a channel's monitoring units as GY/T 379 does:
//!   [`over_limit_ratio`], [`classify_units`], [`MonitorUnit`],
//!   `examples/compliance_check.rs`.
//! - Run the K-weighting filter on its own:
//!   [`kfilter::k_weighting_coeffs`], [`kfilter::apply_biquad`], no example
//!   yet.
//!
//! # Modules
//!
//! - [`kfilter`]: the K-weighting biquad coefficients and state, for a caller
//!   that needs the raw filter.
//!
//! The meters, [`ChannelLayout`], the GY/T profiles and monitoring helpers,
//! and [`Error`] are at the crate root.
//!
//! # Feature flags
//!
//! - `std` (default): link the standard library; without it the crate is
//!   `no_std` + `alloc` and the maths goes through `libm`.
//!
//! # Spec citations
//!
//! ITU-R BS.1770-5 Annex 1 (K-weighting, gating) and Annex 2 (true peak);
//! EBU R 128 v5; EBU Tech 3341 v4 and Tech 3342 v4; NRTA GY/T 282-2014
//! clauses 4.3, 4.4 and 4.6, GY/T 377-2023 clause 5.1 and GY/T 379-2023
//! clauses 9 and 10, from the texts under `private/specs-md/` and
//! `private/specs-md-en/`.
#![cfg_attr(not(feature = "std"), no_std)]
#![cfg_attr(docsrs, feature(doc_cfg))]
#![deny(missing_docs)]

extern crate alloc;

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

mod channel_layout;
mod error;
mod filter;
mod loudness_meter;
mod profile;
mod true_peak;

pub use channel_layout::ChannelLayout;
pub use error::{Error, Result};
pub use filter::MIN_SAMPLE_RATE;
pub use loudness_meter::{LoudnessMeter, MAX_SAMPLE_RATE};
pub use profile::{
    ACCEPTABLE_MAX_RATIO, CHINESE_PROFILES, EBU_PROFILES, EBU_R_128, EBU_R_128_LIVE, GY_T_282_2014,
    GY_T_377_2023_NOISY, GY_T_377_2023_QUIET, LoudnessProfile, MONITOR_OVER_LIMIT_LKFS,
    MonitorUnit, MonitorVerdict, OVER_LIMIT_MAX_RATIO, ProfileReport, classify_ratio,
    classify_units, consecutive_over_limit_ratio, over_limit_ratio,
};
pub use true_peak::TruePeakMeter;

pub mod kfilter {
    //! K-weighting IIR filter coefficients + state (ITU-R BS.1770-5 §Annex 1).
    //!
    //! [`k_weighting_coeffs`] derives the two stage coefficients for any
    //! sample rate from [`crate::MIN_SAMPLE_RATE`] up via a bilinear transform; at 48 kHz they match the
    //! BS.1770-5 Annex 1 tabulated coefficients. The [`crate::LoudnessMeter`]
    //! applies them internally; re-exported here for consumers who need the
    //! raw filter (e.g. visualising the frequency response).

    pub use crate::filter::{BiquadCoeffs, BiquadState, apply_biquad, k_weighting_coeffs};
}
