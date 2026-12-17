//! SEK-rotation ("KM Refresh") parameters — `draft-sharabayko-srt-01` §6.1.6 (KM
//! Refresh), curated at `private/specs-verified/rules/srt-crypto.md` ("KM Refresh — §6.1.6").
//!
//! [`KeyParity`] names one of the two alternating SEKs and [`KmRefreshThresholds`] the
//! packet counts of the schedule. The schedule itself runs in [`crate::link`] (feature `link`),
//! counted in the packets sent under the current send key, so a refreshed key is always
//! installed under the parity the link is not sending with.
//!
//! # Thresholds (§6.1.6, "Recommended values")
//!
//! - **KM Refresh Period = `2^25` packets**: how long a key stays active
//!   before switchover.
//! - **KM Pre-Announcement Period = `4000` packets**: how long *before*
//!   switchover the new key is announced, and — symmetrically — how long
//!   *after* switchover the old key stays valid before decommission. "Both
//!   keys are valid in parallel for `2 * Pre-Announcement Period`", to
//!   tolerate late/retransmitted packets that were encrypted under the old
//!   key.
//!
//! ```text
//! 0 ── refresh - pre_announce ── refresh ── refresh + pre_announce
//!      next key announced        switchover  old key dropped
//! ```
//!
//! [`KmRefreshThresholds::RECOMMENDED`] is the spec's `2^25`/`4000` pair;
//! [`KmRefreshThresholds::new`] takes a scaled-down pair for tests.

use broadcast_core::error::InvalidField;

use crate::error::Error;

/// Which of the two alternating SEKs (`draft-sharabayko-srt-01` §3.1's data
/// packet `KK` field / §6.1.6's odd/even alternation) is meant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum KeyParity {
    /// The even-numbered SEK.
    Even,
    /// The odd-numbered SEK.
    Odd,
}

impl KeyParity {
    /// The other parity — every rotation alternates (§6.1.6).
    pub fn other(self) -> Self {
        match self {
            KeyParity::Even => KeyParity::Odd,
            KeyParity::Odd => KeyParity::Even,
        }
    }

    /// Spec label.
    pub fn name(&self) -> &'static str {
        match self {
            KeyParity::Even => "even",
            KeyParity::Odd => "odd",
        }
    }
}

broadcast_core::impl_spec_display!(KeyParity);

/// Packets one key may encrypt before its keystream repeats: the AES-CTR counter is the salt
/// XOR the 31-bit packet sequence number (§6.1.2).
pub const KEYSTREAM_PACKETS: u64 = 1 << 31;

/// KM Refresh packet-count thresholds (`draft-sharabayko-srt-01` §6.1.6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct KmRefreshThresholds {
    refresh_period: u64,
    pre_announcement_period: u64,
}

impl KmRefreshThresholds {
    /// The draft's own recommended values (§6.1.6): `2^25` packets refresh
    /// period, `4000` packets pre-announcement period.
    pub const RECOMMENDED: KmRefreshThresholds = KmRefreshThresholds {
        refresh_period: 1 << 25,
        pre_announcement_period: 4000,
    };

    /// Thresholds for `refresh_period` packets between switchovers and a
    /// `pre_announcement_period` ahead of it.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidField`] unless `0 < pre_announcement_period <
    /// refresh_period <= KEYSTREAM_PACKETS - pre_announcement_period`: a zero period would
    /// rotate on every packet, a pre-announcement at or past the refresh point would announce
    /// the next key only once it had already replaced the current one, and a key kept for
    /// `KEYSTREAM_PACKETS` (2^31) packets would repeat its keystream, because the cipher counter
    /// follows the 31-bit packet sequence number.
    pub fn new(refresh_period: u64, pre_announcement_period: u64) -> Result<Self, Error> {
        if pre_announcement_period == 0 || pre_announcement_period >= refresh_period {
            return Err(Error::InvalidField(InvalidField::new(
                "pre_announcement_period",
                "must be non-zero and below refresh_period",
            )));
        }
        if refresh_period > KEYSTREAM_PACKETS - pre_announcement_period {
            return Err(Error::InvalidField(InvalidField::new(
                "refresh_period",
                "must leave a pre-announcement below the 2^31 packets one key may encrypt",
            )));
        }
        Ok(KmRefreshThresholds {
            refresh_period,
            pre_announcement_period,
        })
    }

    /// Packets an active key is used for before switchover.
    pub const fn refresh_period(&self) -> u64 {
        self.refresh_period
    }

    /// Packets before switchover the next key is announced, and after
    /// switchover the old key stays valid.
    pub const fn pre_announcement_period(&self) -> u64 {
        self.pre_announcement_period
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;

    #[test]
    fn recommended_thresholds_match_spec_values() {
        assert_eq!(KmRefreshThresholds::RECOMMENDED.refresh_period(), 1 << 25);
        assert_eq!(
            KmRefreshThresholds::RECOMMENDED.pre_announcement_period(),
            4000
        );
    }

    #[test]
    fn new_rejects_degenerate_thresholds() {
        for (refresh, pre_announce) in [(0, 0), (100, 0), (100, 100), (100, 101)] {
            assert!(
                matches!(
                    KmRefreshThresholds::new(refresh, pre_announce),
                    Err(Error::InvalidField(_))
                ),
                "refresh {refresh}, pre-announce {pre_announce} must be rejected"
            );
        }
        assert!(KmRefreshThresholds::new(KEYSTREAM_PACKETS, 4000).is_err());
        assert!(KmRefreshThresholds::new(u64::MAX, 4000).is_err());
        assert!(KmRefreshThresholds::new(KEYSTREAM_PACKETS - 3999, 4000).is_err());
        assert!(KmRefreshThresholds::new(KEYSTREAM_PACKETS - 4000, 4000).is_ok());
        let t = KmRefreshThresholds::new(100, 10).unwrap();
        assert_eq!(t.refresh_period(), 100);
        assert_eq!(t.pre_announcement_period(), 10);
    }

    #[test]
    fn key_parity_alternates_and_labels() {
        assert_eq!(KeyParity::Even.other(), KeyParity::Odd);
        assert_eq!(KeyParity::Odd.other(), KeyParity::Even);
        assert_eq!(KeyParity::Even.to_string(), "even");
        assert_eq!(KeyParity::Odd.to_string(), "odd");
    }
}
