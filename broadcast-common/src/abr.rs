//! Protocol-neutral adaptive-bitrate selection.
//!
//! The one home for the variant model shared by the HLS, DASH and Smooth
//! clients: what a variant declares ([`Variant`]), the caller's limits
//! ([`Policy`]), and the choice itself ([`choose_variant`]). Plain data with
//! no protocol type; a client converts its own manifest's entries into a
//! [`Variant`] and reads the chosen index back.
//!
//! ```
//! use broadcast_common::abr::{Policy, Variant, choose_variant};
//!
//! let variants = [Variant::new(1_000_000), Variant::new(4_000_000), Variant::new(2_000_000)];
//! assert_eq!(choose_variant(&variants, &Policy::default()), 1);
//! let capped = Policy::default().with_max_bandwidth(2_000_000);
//! assert_eq!(choose_variant(&variants, &capped), 2);
//! ```
//!
//! The policy defaults to unlimited in every dimension: no number is chosen by
//! this library. A caller sets a ceiling it can justify for its own content.

use alloc::string::String;
use alloc::vec::Vec;

/// A variant's declared peak bandwidth, bits per second.
///
/// [`u64`] because the protocols that report one do not share a width: an HLS
/// `BANDWIDTH` and a DASH `@bandwidth` are a `u32` and a `u64` (both
/// range-checked where they parse), and a value is carried as given rather
/// than clamped into the narrower.
pub type Bandwidth = u64;

/// A variant's declared average bandwidth, bits per second.
pub type AverageBandwidth = u32;

/// Coded resolution as `(width, height)`, pixels.
pub type Resolution = (u32, u32);

/// The separator between codec strings in a `CODECS`-style list.
const CODEC_SEPARATOR: char = ',';

/// What one variant of a manifest declares.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct Variant {
    /// Declared peak bandwidth, bits per second.
    pub bandwidth: Bandwidth,
    /// Declared average bandwidth, if present.
    pub average_bandwidth: Option<AverageBandwidth>,
    /// Declared resolution, if present.
    pub resolution: Option<Resolution>,
    /// Declared codec list (`CODECS`-style, comma-separated), if present.
    pub codecs: Option<String>,
}

impl Variant {
    /// A variant declaring every fact, as a manifest parser reads them.
    #[must_use]
    pub fn new_declared(
        bandwidth: Bandwidth,
        average_bandwidth: Option<AverageBandwidth>,
        resolution: Option<Resolution>,
        codecs: Option<String>,
    ) -> Self {
        Self {
            bandwidth,
            average_bandwidth,
            resolution,
            codecs,
        }
    }

    /// A variant declaring `bandwidth` and nothing else.
    #[must_use]
    pub fn new(bandwidth: Bandwidth) -> Self {
        Self {
            bandwidth,
            ..Self::default()
        }
    }

    /// Attach a declared average bandwidth.
    #[must_use]
    pub fn with_average_bandwidth(mut self, average_bandwidth: AverageBandwidth) -> Self {
        self.average_bandwidth = Some(average_bandwidth);
        self
    }

    /// Attach a declared resolution.
    #[must_use]
    pub fn with_resolution(mut self, resolution: Resolution) -> Self {
        self.resolution = Some(resolution);
        self
    }

    /// Attach a declared codec list.
    #[must_use]
    pub fn with_codecs(mut self, codecs: String) -> Self {
        self.codecs = Some(codecs);
        self
    }
}

/// The caller's limits on a chosen variant.
///
/// Every field defaults to unlimited, so [`Policy::default`] allows every
/// variant and [`choose_variant`] picks the highest-bandwidth one.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct Policy {
    /// Skip a variant whose declared bandwidth is above this, bits per second.
    pub max_bandwidth: Option<Bandwidth>,
    /// Skip a variant whose declared height is above this, pixels.
    pub max_height: Option<u32>,
    /// When present, every comma-separated codec entry of a variant that
    /// declares codecs must start with one of these prefixes.
    pub supported_codecs: Option<Vec<String>>,
}

impl Policy {
    /// Set [`Policy::max_bandwidth`].
    #[must_use]
    pub fn with_max_bandwidth(mut self, max_bandwidth: Bandwidth) -> Self {
        self.max_bandwidth = Some(max_bandwidth);
        self
    }

    /// Set [`Policy::max_height`].
    #[must_use]
    pub fn with_max_height(mut self, max_height: u32) -> Self {
        self.max_height = Some(max_height);
        self
    }

    /// Set [`Policy::supported_codecs`].
    #[must_use]
    pub fn with_supported_codecs(mut self, supported_codecs: Vec<String>) -> Self {
        self.supported_codecs = Some(supported_codecs);
        self
    }
}

/// Whether `policy` admits `variant`.
#[must_use]
pub fn allowed(variant: &Variant, policy: &Policy) -> bool {
    if policy
        .max_bandwidth
        .is_some_and(|max| variant.bandwidth > max)
    {
        return false;
    }
    if let Some(max_height) = policy.max_height
        && variant
            .resolution
            .is_some_and(|(_, height)| height > max_height)
    {
        return false;
    }
    match (&policy.supported_codecs, &variant.codecs) {
        (Some(supported), Some(codecs)) => codecs.split(CODEC_SEPARATOR).all(|entry| {
            let entry = entry.trim();
            entry.is_empty() || supported.iter().any(|prefix| entry.starts_with(prefix))
        }),
        _ => true,
    }
}

/// Choose a variant index according to `policy`: the highest-bandwidth variant
/// the policy allows, else the lowest-bandwidth one when it allows none; `0`
/// for an empty list.
///
/// Ties keep the earliest variant in list order.
#[must_use]
pub fn choose_variant(variants: &[Variant], policy: &Policy) -> usize {
    let best = |candidates: &mut dyn Iterator<Item = usize>, higher: bool| {
        candidates.fold(None, |acc: Option<usize>, i| match acc {
            None => Some(i),
            Some(best) => {
                let better = if higher {
                    variants[i].bandwidth > variants[best].bandwidth
                } else {
                    variants[i].bandwidth < variants[best].bandwidth
                };
                if better { Some(i) } else { Some(best) }
            }
        })
    };
    let mut admitted = (0..variants.len()).filter(|&i| allowed(&variants[i], policy));
    if let Some(best) = best(&mut admitted, true) {
        return best;
    }
    best(&mut (0..variants.len()), false).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;
    use alloc::vec;

    fn list(bandwidths: &[Bandwidth]) -> Vec<Variant> {
        bandwidths.iter().copied().map(Variant::new).collect()
    }

    #[test]
    fn empty_list_chooses_zero() {
        assert_eq!(choose_variant(&[], &Policy::default()), 0);
    }

    #[test]
    fn unlimited_policy_chooses_the_highest() {
        assert_eq!(
            choose_variant(
                &list(&[1_000_000, 4_000_000, 2_000_000]),
                &Policy::default()
            ),
            1
        );
    }

    #[test]
    fn the_bandwidth_cap_is_inclusive() {
        let variants = list(&[1_000_000, 2_000_000, 4_000_000]);
        assert_eq!(
            choose_variant(&variants, &Policy::default().with_max_bandwidth(2_000_000)),
            1
        );
        assert_eq!(
            choose_variant(&variants, &Policy::default().with_max_bandwidth(1_999_999)),
            0
        );
    }

    #[test]
    fn no_admitted_variant_falls_back_to_the_lowest() {
        let variants = list(&[4_000_000, 4_000_000]);
        assert_eq!(
            choose_variant(&variants, &Policy::default().with_max_bandwidth(1)),
            0
        );
    }

    #[test]
    fn a_tie_between_two_admitted_variants_keeps_the_first() {
        let variants = list(&[2_000_000, 4_000_000, 4_000_000]);
        assert_eq!(choose_variant(&variants, &Policy::default()), 1);
        assert_eq!(
            choose_variant(&variants, &Policy::default().with_max_bandwidth(2_000_000)),
            0
        );
        assert_eq!(
            choose_variant(&variants, &Policy::default().with_max_bandwidth(4_000_000)),
            1
        );
    }

    #[test]
    fn a_fallback_tie_keeps_the_first_lowest() {
        let variants = list(&[4_000_000, 1_000_000, 1_000_000]);
        assert_eq!(
            choose_variant(&variants, &Policy::default().with_max_bandwidth(1)),
            1
        );
    }

    #[test]
    fn the_height_cap_skips_a_taller_variant() {
        let variants = vec![
            Variant::new(1_000_000).with_resolution((320, 180)),
            Variant::new(2_000_000).with_resolution((1280, 720)),
            Variant::new(3_000_000),
        ];
        assert_eq!(
            choose_variant(&variants, &Policy::default().with_max_height(540)),
            2,
            "a variant that declares no resolution is not bounded by the cap"
        );
    }

    #[test]
    fn every_codec_entry_must_have_a_supported_prefix() {
        let variants = vec![
            Variant::new(1_000_000).with_codecs("avc1.4d401f,mp4a.40.2".to_string()),
            Variant::new(2_000_000).with_codecs("hvc1.1.6.L120,mp4a.40.2".to_string()),
            Variant::new(3_000_000).with_codecs("avc1.640028,opus".to_string()),
        ];
        let policy = Policy::default().with_supported_codecs(vec!["avc1".to_string()]);
        assert_eq!(choose_variant(&variants, &policy), 0);
        let none = Policy::default().with_supported_codecs(vec!["vp09".to_string()]);
        assert_eq!(
            choose_variant(&variants, &none),
            0,
            "nothing admitted: the lowest bandwidth"
        );
    }
}
