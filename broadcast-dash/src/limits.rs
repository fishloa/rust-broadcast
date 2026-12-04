//! Hostile-input bounds for MPD parsing and segment description.
//!
//! An MPD is fetched from a server the player does not control, so every
//! dimension of it that costs memory or CPU has a named ceiling and a typed
//! error ([`crate::error::MpdError::TooLarge`]) instead of an allocation.
//! Every number is the caller's: this crate holds no default for any of them,
//! because what a hostile download may cost is the application's policy, not a
//! number a library can choose.

/// The bounds applied by [`Mpd::parse_with`](broadcast_core::ParseWith::parse_with). A caller builds one with every
/// field stated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Largest MPD document accepted, in bytes.
    pub max_bytes: usize,
    /// Deepest element nesting accepted.
    pub max_depth: usize,
    /// Most elements (of any namespace) accepted in one document.
    pub max_elements: usize,
    /// Longest single attribute value accepted, in bytes.
    pub max_attribute_bytes: usize,
    /// Most attributes accepted on one element.
    pub max_attributes: usize,
    /// Most `Period` elements accepted.
    pub max_periods: usize,
    /// Most `AdaptationSet` elements accepted in one `Period`.
    pub max_adaptation_sets: usize,
    /// Most `Representation` elements accepted in one `AdaptationSet`.
    pub max_representations: usize,
    /// Most `S` entries accepted in one `SegmentTimeline`.
    pub max_timeline_entries: usize,
    /// Most `BaseURL` alternates accepted on one level.
    pub max_base_urls: usize,
    /// Most `SegmentURL` entries accepted in one `SegmentList`.
    pub max_segment_urls: usize,
}

impl Limits {
    /// The XML-level subset of these bounds as the shared
    /// [`XmlLimits`](broadcast_common::xml_chars::XmlLimits) the MPD reader
    /// enforces through an [`XmlBudget`](broadcast_common::xml_chars::XmlBudget).
    #[must_use]
    pub fn xml_limits(&self) -> broadcast_common::xml_chars::XmlLimits {
        broadcast_common::xml_chars::XmlLimits {
            max_bytes: self.max_bytes,
            max_depth: self.max_depth,
            max_elements: self.max_elements,
            max_attribute_bytes: self.max_attribute_bytes,
            max_attributes: self.max_attributes,
        }
    }
}

const DASH_BYTES: [usize; 4] = [1 << 20, 2 << 20, 4 << 20, 16 << 20];
const DASH_DEPTH: [usize; 4] = [16, 32, 32, 64];
const DASH_ELEMENTS: [usize; 4] = [25_000, 50_000, 100_000, 400_000];
const DASH_ATTRIBUTE_BYTES: [usize; 4] = [4096, 8192, 8192, 32_768];
const DASH_ATTRIBUTES: [usize; 4] = [64, 128, 256, 1024];
const DASH_PERIODS: [usize; 4] = [128, 512, 1000, 4096];
const DASH_BASE_URLS: [usize; 4] = [16, 32, 64, 256];

impl Limits {
    /// The [`broadcast_core::Profile`] preset, replaceable through its `with_*`
    /// setters. Embedded values are provisional until measured on armv7/wasm32
    /// (#4766).
    #[must_use]
    pub fn for_profile(profile: broadcast_core::Profile) -> Self {
        fn pick<T: Copy>(profile: broadcast_core::Profile, values: &[T]) -> T {
            match values {
                [first, second, third, fourth, ..] => {
                    profile.select(*first, *second, *third, *fourth)
                }
                _ => *values.first().unwrap(),
            }
        }
        Self {
            max_bytes: pick(profile, &DASH_BYTES),
            max_depth: pick(profile, &DASH_DEPTH),
            max_elements: pick(profile, &DASH_ELEMENTS),
            max_attribute_bytes: pick(profile, &DASH_ATTRIBUTE_BYTES),
            max_attributes: pick(profile, &DASH_ATTRIBUTES),
            max_periods: pick(profile, &DASH_PERIODS),
            max_adaptation_sets: pick(profile, &DASH_PERIODS),
            max_representations: pick(profile, &DASH_PERIODS),
            max_timeline_entries: pick(profile, &DASH_ELEMENTS),
            max_base_urls: pick(profile, &DASH_BASE_URLS),
            max_segment_urls: pick(profile, &DASH_ELEMENTS),
        }
    }

    /// Replace [`Self::max_bytes`].
    #[must_use]
    pub fn with_max_bytes(mut self, value: usize) -> Self {
        self.max_bytes = value;
        self
    }

    /// Replace [`Self::max_depth`].
    #[must_use]
    pub fn with_max_depth(mut self, value: usize) -> Self {
        self.max_depth = value;
        self
    }

    /// Replace [`Self::max_elements`].
    #[must_use]
    pub fn with_max_elements(mut self, value: usize) -> Self {
        self.max_elements = value;
        self
    }
}

#[cfg(test)]
mod preset_tests {
    use super::*;
    use broadcast_core::Profile;

    #[test]
    fn server_literals_and_growth_are_pinned() {
        let server = Limits::for_profile(Profile::Server);
        assert_eq!(server.max_bytes, 4 << 20);
        assert_eq!(server.max_elements, 100_000);
        assert_eq!(server.max_periods, 1000);
        assert_eq!(Limits::for_profile(Profile::Headend).max_bytes, 16 << 20);
        let bytes = Profile::ALL.map(|p| Limits::for_profile(p).max_bytes);
        assert!(bytes.windows(2).all(|w| w[0] <= w[1]));
    }
}
