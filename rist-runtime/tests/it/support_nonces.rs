//! Nonce sources for the PSK tunnel tests.

use rist_runtime::tunnel::endpoint::NonceSource;

/// The operating system's generator, as a real caller uses.
pub(crate) struct OsRandom;

impl NonceSource for OsRandom {
    fn random_u32(&mut self) -> u32 {
        let mut b = [0u8; 4];
        getrandom::fill(&mut b).unwrap();
        u32::from_be_bytes(b)
    }
}

/// Successive values from a start: deterministic and never repeating.
pub(crate) struct Counter(pub(crate) u32);

impl NonceSource for Counter {
    fn random_u32(&mut self) -> u32 {
        self.0 += 1;
        self.0
    }
}

/// The same value every time: a broken generator.
pub(crate) struct Stuck(pub(crate) u32);

impl NonceSource for Stuck {
    fn random_u32(&mut self) -> u32 {
        self.0
    }
}
