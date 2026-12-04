//! The one place this crate reads a clock: seeding a process-unique
//! [`HlsOriginConfig`](crate::server::HlsOriginConfig) instance token.
//!
//! The engines stay sans-IO. A caller that wants a deterministic token passes
//! its own `u64` instead of calling [`process_unique_instance`].

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static SEED: OnceLock<u64> = OnceLock::new();
static CALLS: AtomicU64 = AtomicU64::new(0);

/// A non-zero instance token that differs on every call in this process and
/// between process starts.
///
/// The first call seeds from the wall clock (nanoseconds since the Unix epoch);
/// each call then adds a per-process counter, so two calls never repeat and a
/// restart begins at a fresh seed.
#[must_use]
pub fn process_unique_instance() -> u64 {
    let seed = *SEED.get_or_init(|| {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_nanos());
        u64::try_from(nanos).unwrap_or(u64::MAX)
    });
    loop {
        let token = seed.wrapping_add(CALLS.fetch_add(1, Ordering::Relaxed));
        if token != 0 {
            return token;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_calls_differ_and_are_non_zero() {
        let first = process_unique_instance();
        let second = process_unique_instance();
        assert_ne!(first, second);
        assert_ne!(first, 0);
        assert_ne!(second, 0);
    }
}
