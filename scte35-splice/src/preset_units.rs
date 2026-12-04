//! The units the `for_profile` presets (#4766) are written in.

/// `n` as a [`core::num::NonZeroUsize`], or the smallest one for `0`, so a
/// preset constant can be written as a plain count.
pub(crate) const fn non_zero(n: usize) -> core::num::NonZeroUsize {
    match core::num::NonZeroUsize::new(n) {
        Some(n) => n,
        None => core::num::NonZeroUsize::MIN,
    }
}
