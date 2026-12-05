//! Per-unit byte ceilings shared by the profile presets (#4809).
//!
//! A unit is one media sample, access unit, PES unit, fragment, segment,
//! playlist, manifest or other document the reader accepts at once. The
//! ceiling is a bound on hostile input, not an allocation or a profile
//! budget: every profile, `Embedded` included, must accept real 4K media
//! (a 10 s 4K segment at 50 Mbit/s, and a 4K intra frame). Counts, ring
//! capacities, retention and concurrency still scale with the profile.

/// The 64 MiB per-unit ceiling every profile uses: a 4K-safe bound that stays
/// a ceiling, not a per-profile allocation (#4809).
pub const UNIT_BYTES_4K: usize = 64 * broadcast_core::units::MIB as usize;
