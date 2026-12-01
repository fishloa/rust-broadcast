//! Rescaling a tick count between two timescales (ticks per second).
//!
//! One home for `ticks * to / from` so the rounding mode is explicit at every
//! call site and the edge cases are decided once:
//!
//! - A timescale is a [`Timescale`], which is non-zero by construction, so a
//!   rescale never divides by zero and there is no "treat `0` as `1`" path to
//!   inherit: a zero timescale arriving from the wire (`mdhd`/`TimeScale`, an
//!   MPD `@timescale`, a manifest) is an error at the boundary that parses it
//!   ([`Timescale::try_new`]), never a silently wrong value here.
//! - The multiply saturates instead of wrapping, so an absurd tick count
//!   clamps rather than producing a small wrong value.
//! - The `_i64` / `_u64` forms saturate to the target type; `_u64` clamps a
//!   negative result to `0`.
//!
//! [`rescale`]: self::rescale

use crate::error::InvalidValue;

/// How a fractional result is brought to a whole tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Rounding {
    /// Toward negative infinity.
    Floor,
    /// To the nearest tick, halves away from zero.
    Nearest,
    /// Toward positive infinity.
    Ceil,
    /// Toward zero (plain integer division).
    TowardZero,
}

impl Rounding {
    /// Label of the rounding mode.
    pub fn name(&self) -> &'static str {
        match self {
            Rounding::Floor => "floor",
            Rounding::Ceil => "ceil",
            Rounding::Nearest => "nearest",
            Rounding::TowardZero => "toward zero",
        }
    }
}

crate::impl_spec_display!(Rounding);

/// A media timescale from a literal (or a named constant) the compiler can
/// prove non-zero.
///
/// The whole check happens at compile time: the `match` sits in an inline
/// `const` block, so `timescale!(0)` is a compile error even inside a `fn` and
/// there is no runtime path that could reach the `panic!`.
///
/// ```compile_fail
/// // A zero timescale cannot be named, not even inside a function.
/// fn price() -> broadcast_core::timescale::Timescale {
///     broadcast_core::timescale!(0)
/// }
/// ```
///
/// ```
/// let t = broadcast_core::timescale!(90_000);
/// assert_eq!(t.get(), 90_000);
/// let micros = ::broadcast_core::timescale!(::broadcast_core::timescale::MICROS_PER_SECOND);
/// assert_eq!(micros, ::broadcast_core::timescale::Timescale::MICROS);
/// ```
#[macro_export]
macro_rules! timescale {
    ($value:expr) => {
        const {
            match ::core::num::NonZeroU32::new($value) {
                ::core::option::Option::Some(nz) => $crate::timescale::Timescale::from_nonzero(nz),
                ::core::option::Option::None => panic!("a timescale is never zero"),
            }
        }
    };
}

/// A media timescale (ticks per second), guaranteed non-zero.
///
/// The wire can carry a zero timescale (a parsed `mdhd`/`TimeScale` field, an
/// MPD `@timescale`, a Smooth `StreamIndex@TimeScale`); such a field is an
/// error at the parse boundary ([`Self::try_new`]), not a value to flatten to
/// `1`. Every rescale below takes a `Timescale`, so a zero can neither reach
/// the arithmetic nor become a silently wrong result.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[cfg_attr(feature = "serde", serde(transparent))]
pub struct Timescale(core::num::NonZeroU32);

impl Timescale {
    /// Ticks per second of the microsecond timescale.
    pub const MICROS: Self = crate::timescale!(MICROS_PER_SECOND);

    /// Ticks per second of the nanosecond timescale.
    pub const NANOS: Self = crate::timescale!(1_000_000_000);

    /// A timescale from a value already known non-zero, with no failure path.
    ///
    /// A literal belongs in [`timescale!`](crate::timescale!), which proves it
    /// non-zero at compile time; a runtime `u32` goes through [`Self::new`] or
    /// [`Self::try_new`], which report the zero instead of panicking.
    #[must_use]
    pub const fn from_nonzero(value: core::num::NonZeroU32) -> Self {
        Self(value)
    }

    /// Construct from a raw value, returning `None` for zero.
    #[must_use]
    pub const fn new(value: u32) -> Option<Self> {
        match core::num::NonZeroU32::new(value) {
            Some(nz) => Some(Self(nz)),
            None => None,
        }
    }

    /// Fallible constructor; zero is an error.
    ///
    /// # Errors
    /// [`InvalidValue`] (`field: "timescale"`) when `value` is zero.
    pub fn try_new(value: u32) -> Result<Self, InvalidValue> {
        core::num::NonZeroU32::new(value)
            .map(Self)
            .ok_or(InvalidValue {
                field: "timescale",
                value: u64::from(value),
                reason: "must be non-zero",
            })
    }

    /// The same timescale as a `u64` (the wire/form fields that carry it
    /// wider than 32 bits, e.g. an MPD `@timescale`).
    #[must_use]
    pub const fn as_u64(self) -> u64 {
        self.0.get() as u64
    }

    /// The underlying ticks-per-second value.
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0.get()
    }
}

impl core::fmt::Debug for Timescale {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        core::fmt::Debug::fmt(&self.0.get(), f)
    }
}

impl core::fmt::Display for Timescale {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        core::fmt::Display::fmt(&self.0, f)
    }
}

impl From<core::num::NonZeroU32> for Timescale {
    fn from(v: core::num::NonZeroU32) -> Self {
        Self(v)
    }
}

impl From<Timescale> for u32 {
    fn from(t: Timescale) -> Self {
        t.0.get()
    }
}

impl From<Timescale> for u64 {
    fn from(t: Timescale) -> Self {
        t.0.get() as u64
    }
}

impl From<Timescale> for core::num::NonZeroU32 {
    fn from(t: Timescale) -> Self {
        t.0
    }
}

impl TryFrom<u32> for Timescale {
    type Error = InvalidValue;

    /// The only lossless way to convert a runtime `u32`: a `0` is the same
    /// typed error [`Timescale::try_new`] returns, never a silent `1`.
    fn try_from(v: u32) -> Result<Self, Self::Error> {
        Self::try_new(v)
    }
}

impl TryFrom<u64> for Timescale {
    type Error = InvalidValue;

    /// A `u64` carrier narrowed at its boundary: a value past 32 bits or a
    /// `0` is a typed error, never a truncation.
    fn try_from(v: u64) -> Result<Self, Self::Error> {
        let narrow = u32::try_from(v).map_err(|_| InvalidValue {
            field: "timescale",
            value: v,
            reason: "timescale does not fit 32 bits",
        })?;
        Self::try_new(narrow)
    }
}

impl From<Timescale> for i128 {
    fn from(t: Timescale) -> Self {
        i128::from(t.0.get())
    }
}

impl From<Timescale> for usize {
    fn from(t: Timescale) -> Self {
        t.0.get() as usize
    }
}

/// Ticks per second of the microsecond timescale ([`Timescale::MICROS`]).
pub const MICROS_PER_SECOND: u32 = 1_000_000;

/// `ticks` rescaled from `from` to `to` ticks per second.
#[must_use]
pub fn rescale(ticks: i128, from: Timescale, to: Timescale, rounding: Rounding) -> i128 {
    let den = i128::from(from.get());
    let num = ticks.saturating_mul(i128::from(to.get()));
    match rounding {
        Rounding::Floor => num.div_euclid(den),
        Rounding::Ceil => {
            let floor = num.div_euclid(den);
            if num.rem_euclid(den) == 0 {
                floor
            } else {
                floor.saturating_add(1)
            }
        }
        Rounding::TowardZero => num / den,
        Rounding::Nearest => {
            let half = den >> 1;
            if num >= 0 {
                num.saturating_add(half) / den
            } else {
                num.saturating_sub(half) / den
            }
        }
    }
}

/// `ticks` at `timescale` as microseconds.
#[must_use]
pub fn to_micros(ticks: i128, timescale: Timescale, rounding: Rounding) -> i128 {
    rescale(ticks, timescale, Timescale::MICROS, rounding)
}

/// `us` microseconds as ticks at `timescale`.
#[must_use]
pub fn from_micros(us: i128, timescale: Timescale, rounding: Rounding) -> i128 {
    rescale(us, Timescale::MICROS, timescale, rounding)
}

/// Exact comparison of `a / a_ts` with `b / b_ts` seconds, without rounding.
#[must_use]
pub fn cmp_ticks(a: i64, a_ts: Timescale, b: i64, b_ts: Timescale) -> core::cmp::Ordering {
    let a_ts = i128::from(a_ts.get());
    let b_ts = i128::from(b_ts.get());
    (i128::from(a) * b_ts).cmp(&(i128::from(b) * a_ts))
}

/// `ticks` at `timescale` as a [`Duration`](core::time::Duration), saturating at the longest
/// duration a `u64` of nanoseconds holds.
#[must_use]
pub fn to_duration(ticks: u64, timescale: Timescale, rounding: Rounding) -> core::time::Duration {
    core::time::Duration::from_nanos(rescale_u64(ticks, timescale, Timescale::NANOS, rounding))
}

/// `duration` as ticks at `timescale`, saturating at `u64::MAX`.
#[must_use]
pub fn from_duration(
    duration: core::time::Duration,
    timescale: Timescale,
    rounding: Rounding,
) -> u64 {
    let nanos = i128::try_from(duration.as_nanos()).unwrap_or(i128::MAX);
    u64::try_from(rescale(nanos, Timescale::NANOS, timescale, rounding)).unwrap_or(u64::MAX)
}

/// A timestamp with the timescale its ticks are in: the one carrier for the
/// `(i64, Timescale)` pairs that cross crate APIs.
///
/// Equality and order compare the instants, not the representation: one
/// second at 1 Hz equals 90 000 ticks at 90 kHz ([`cmp_ticks`]).
#[derive(Debug, Clone, Copy)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct MediaTime {
    ticks: i64,
    timescale: Timescale,
}

impl MediaTime {
    /// `ticks` at `timescale`.
    #[must_use]
    pub const fn new(ticks: i64, timescale: Timescale) -> Self {
        Self { ticks, timescale }
    }

    /// The tick count.
    #[must_use]
    pub const fn ticks(self) -> i64 {
        self.ticks
    }

    /// The ticks per second the count is in.
    #[must_use]
    pub const fn timescale(self) -> Timescale {
        self.timescale
    }

    /// The same instant at timescale `to`, rounded as `rounding` says.
    #[must_use]
    pub fn rescale(self, to: Timescale, rounding: Rounding) -> Self {
        Self::new(rescale_i64(self.ticks, self.timescale, to, rounding), to)
    }

    /// The instant in microseconds.
    #[must_use]
    pub fn to_micros(self, rounding: Rounding) -> i64 {
        rescale_i64(self.ticks, self.timescale, Timescale::MICROS, rounding)
    }

    /// The instant as a [`Duration`](core::time::Duration), a negative time as zero.
    #[must_use]
    pub fn to_duration(self, rounding: Rounding) -> core::time::Duration {
        to_duration(
            u64::try_from(self.ticks).unwrap_or(0),
            self.timescale,
            rounding,
        )
    }

    /// `self + other` in `self`'s timescale (`other` rescaled as `rounding`
    /// says), or `None` when the sum overflows `i64`.
    #[must_use]
    pub fn checked_add(self, other: Self, rounding: Rounding) -> Option<Self> {
        let other = other.rescale(self.timescale, rounding);
        Some(Self::new(
            self.ticks.checked_add(other.ticks)?,
            self.timescale,
        ))
    }
}

impl PartialEq for MediaTime {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == core::cmp::Ordering::Equal
    }
}

impl Eq for MediaTime {}

impl PartialOrd for MediaTime {
    fn partial_cmp(&self, other: &Self) -> Option<core::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for MediaTime {
    fn cmp(&self, other: &Self) -> core::cmp::Ordering {
        cmp_ticks(self.ticks, self.timescale, other.ticks, other.timescale)
    }
}

/// [`rescale`] on `i64` ticks, saturating to the `i64` range.
#[must_use]
pub fn rescale_i64(ticks: i64, from: Timescale, to: Timescale, rounding: Rounding) -> i64 {
    let scaled = rescale(i128::from(ticks), from, to, rounding);
    i64::try_from(scaled).unwrap_or(if scaled < 0 { i64::MIN } else { i64::MAX })
}

/// [`rescale`] on `u64` ticks, saturating to the `u64` range.
#[must_use]
pub fn rescale_u64(ticks: u64, from: Timescale, to: Timescale, rounding: Rounding) -> u64 {
    let scaled = rescale(i128::from(ticks), from, to, rounding);
    u64::try_from(scaled).unwrap_or(if scaled < 0 { 0 } else { u64::MAX })
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;

    const T1: Timescale = crate::timescale!(1);
    const T48K: Timescale = crate::timescale!(48_000);
    const T90K: Timescale = crate::timescale!(90_000);

    fn ts(value: u32) -> Timescale {
        Timescale::try_new(value).expect("a non-zero timescale")
    }

    #[test]
    fn rounding_modes_differ_on_a_half_and_a_negative() {
        let two = ts(2);
        assert_eq!(rescale(3, two, T1, Rounding::Floor), 1);
        assert_eq!(rescale(3, two, T1, Rounding::Nearest), 2);
        assert_eq!(rescale(3, two, T1, Rounding::TowardZero), 1);
        assert_eq!(rescale(-3, two, T1, Rounding::Floor), -2);
        assert_eq!(rescale(-3, two, T1, Rounding::Nearest), -2);
        assert_eq!(rescale(-3, two, T1, Rounding::TowardZero), -1);
    }

    #[test]
    fn micros_helpers_are_rescale_against_one_million() {
        let three = ts(3);
        assert_eq!(to_micros(90_000, T90K, Rounding::Floor), 1_000_000);
        assert_eq!(to_micros(1, three, Rounding::TowardZero), 333_333);
        assert_eq!(to_micros(-1, three, Rounding::Floor), -333_334);
        assert_eq!(from_micros(1_000_001, T90K, Rounding::Ceil), 90_001);
        assert_eq!(from_micros(1_000_001, T90K, Rounding::Floor), 90_000);
        assert_eq!(to_micros(5, T1, Rounding::Floor), 5_000_000);
    }

    #[test]
    fn identity_and_known_conversion() {
        assert_eq!(rescale(90_000, T90K, T90K, Rounding::Nearest), 90_000);
        assert_eq!(rescale(48_000, T48K, T90K, Rounding::Floor), 90_000);
        assert_eq!(rescale_u64(1024, T48K, T90K, Rounding::Nearest), 1920);
    }

    /// A zero timescale has no panicking constructor: a runtime `u32` goes
    /// through the fallible `try_new`/`TryFrom` and is answered with a
    /// typed error, never a `panic!` a caller cannot see in the signature.
    #[test]
    fn a_zero_timescale_is_an_error_from_every_runtime_constructor() {
        assert_eq!(
            Timescale::try_new(0).map(Timescale::get),
            Err(InvalidValue {
                field: "timescale",
                value: 0,
                reason: "must be non-zero",
            })
        );
        assert_eq!(
            Timescale::try_from(0u32).map(Timescale::get),
            Err(InvalidValue {
                field: "timescale",
                value: 0,
                reason: "must be non-zero",
            })
        );
    }

    /// The literal macro builds the value it names, in a `const` item and in an
    /// ordinary expression alike (the compile-time proof is what lets it).
    #[test]
    fn the_literal_macro_names_the_timescale_it_is_given() {
        const T: Timescale = crate::timescale!(90_000);
        assert_eq!(T.get(), 90_000);
        assert_eq!(crate::timescale!(1).get(), 1);
        assert_eq!(Timescale::from_nonzero(core::num::NonZeroU32::MIN).get(), 1);
    }

    /// A zero timescale cannot reach the arithmetic: the type has no zero
    /// value, and the boundary that reads a wire value refuses it with a
    /// typed error naming the field instead of flattening it to `1`.
    #[test]
    fn zero_timescale_is_rejected_not_flattened_to_one() {
        assert!(Timescale::try_new(0).is_err());
        let err = Timescale::try_new(0).expect_err("a zero timescale is an error");
        assert_eq!(err.field, "timescale");
        assert_eq!(err.value, 0);
        assert_eq!(err.reason, "must be non-zero");
        assert_eq!(Timescale::try_new(1).map(Timescale::get), Ok(1));
        assert_eq!(Timescale::try_new(90_000).map(Timescale::get), Ok(90_000));
        // 1 Hz is the identity timescale, never a stand-in for "unknown".
        assert_eq!(to_micros(7, T1, Rounding::Floor), 7_000_000);
    }

    /// The fallible conversion is the only way a runtime `u32` becomes a
    /// `Timescale`, so `.try_into()` on a wire zero is that same typed error
    /// — it can never be flattened to `1` Hz.
    #[test]
    fn timescale_try_from_u32_rejects_zero() {
        let err = Timescale::try_from(0u32).expect_err("a zero timescale is an error");
        assert_eq!(err.field, "timescale");
        assert_eq!(err.value, 0);
        assert_eq!(err.reason, "must be non-zero");
        let ok: Timescale = 90_000u32.try_into().expect("non-zero converts");
        assert_eq!(ok, T90K);
        assert_eq!(u32::from(ok), 90_000);
    }

    #[test]
    fn saturates_instead_of_wrapping() {
        let max = ts(u32::MAX);
        assert_eq!(rescale_i64(i64::MAX, T1, max, Rounding::Floor), i64::MAX);
        assert_eq!(rescale_i64(i64::MIN, T1, max, Rounding::Floor), i64::MIN);
        assert_eq!(rescale_u64(u64::MAX, T1, max, Rounding::Nearest), u64::MAX);
        assert_eq!(rescale_u64(0, T1, T1, Rounding::Nearest), 0);
        assert_eq!(rescale(i128::MAX, T1, ts(2), Rounding::Floor), i128::MAX);
    }

    #[test]
    fn ceil_rounds_toward_positive_infinity() {
        let two = ts(2);
        assert_eq!(rescale(3, two, T1, Rounding::Ceil), 2);
        assert_eq!(rescale(4, two, T1, Rounding::Ceil), 2);
        assert_eq!(rescale(-3, two, T1, Rounding::Ceil), -1);
        assert_eq!(rescale(-4, two, T1, Rounding::Ceil), -2);
        assert_eq!(rescale(5, T1, T1, Rounding::Ceil), 5);
        assert_eq!(
            rescale_i64(i64::MAX, T1, ts(u32::MAX), Rounding::Ceil),
            i64::MAX
        );
    }

    #[test]
    fn cmp_ticks_is_exact_across_timescales() {
        use core::cmp::Ordering::{Equal, Greater, Less};
        assert_eq!(cmp_ticks(90_000, T90K, 48_000, T48K), Equal);
        assert_eq!(cmp_ticks(1, ts(3), 1, ts(2)), Less);
        assert_eq!(cmp_ticks(i64::MAX, T1, i64::MAX, ts(2)), Greater);
        assert_eq!(cmp_ticks(5, T1, 5, T1), Equal);
    }

    #[test]
    fn labels() {
        assert_eq!(Rounding::Ceil.to_string(), "ceil");
        assert_eq!(Rounding::Nearest.name(), "nearest");
        assert_eq!(Rounding::TowardZero.to_string(), "toward zero");
    }

    #[test]
    fn a_u64_timescale_narrows_with_a_typed_error() {
        assert_eq!(Timescale::try_from(90_000u64), Ok(T90K));
        assert!(Timescale::try_from(0u64).is_err());
        assert!(Timescale::try_from(u64::from(u32::MAX) + 1).is_err());
    }

    #[test]
    fn durations_and_ticks_convert_both_ways() {
        let one_and_a_half = core::time::Duration::from_millis(1_500);
        assert_eq!(
            from_duration(one_and_a_half, T90K, Rounding::Nearest),
            135_000
        );
        assert_eq!(
            to_duration(135_000, T90K, Rounding::Nearest),
            one_and_a_half
        );
        assert_eq!(
            from_duration(core::time::Duration::MAX, T90K, Rounding::Floor),
            u64::MAX
        );
    }

    #[test]
    fn media_time_orders_by_instant_not_representation() {
        let second = MediaTime::new(1, T1);
        let same = MediaTime::new(90_000, T90K);
        assert_eq!(second, same);
        assert!(MediaTime::new(90_001, T90K) > second);
        assert_eq!(second.rescale(T90K, Rounding::Floor).ticks(), 90_000);
        assert_eq!(second.to_micros(Rounding::Floor), 1_000_000);
        assert_eq!(
            second.to_duration(Rounding::Floor),
            core::time::Duration::from_secs(1)
        );
        assert_eq!(
            MediaTime::new(-5, T90K).to_duration(Rounding::Floor),
            core::time::Duration::ZERO
        );
    }

    #[test]
    fn media_time_addition_is_checked_and_in_the_receivers_timescale() {
        let sum = MediaTime::new(90_000, T90K)
            .checked_add(MediaTime::new(2, T1), Rounding::Floor)
            .expect("fits");
        assert_eq!((sum.ticks(), sum.timescale()), (270_000, T90K));
        assert_eq!(
            MediaTime::new(i64::MAX, T90K).checked_add(MediaTime::new(1, T90K), Rounding::Floor),
            None
        );
    }
}
