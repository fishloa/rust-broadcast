//! Hostile-input bounds for MPD parsing and segment description.
//!
//! An MPD is fetched from a server the player does not control, so every
//! dimension of it that costs memory or CPU has a named ceiling and a typed
//! error ([`crate::error::MpdError::TooLarge`]) instead of an allocation.
//! Every number is the caller's: a [`Limits::for_profile`] preset, whose every
//! value is a documented constant, or the application's own policy.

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

/// Embedded: 4 MiB, the largest real VOD MPD, so no real document is refused. Provisional until measured on armv7/wasm32 (#4766).
const DASH_MAX_BYTES_EMBEDDED: usize = 4 << 20;
/// Device: 4 MiB, the largest real VOD MPD a player meets.
const DASH_MAX_BYTES_DEVICE: usize = 4 << 20;
/// Server: 4 MiB, the value the origin always used.
const DASH_MAX_BYTES_SERVER: usize = 4 << 20;
/// Headend: 16 MiB, an MPD describing many programmes.
const DASH_MAX_BYTES_HEADEND: usize = 16 << 20;
/// Embedded: 16 levels, twice the deepest MPD schema path. Provisional until measured on armv7/wasm32 (#4766).
const DASH_MAX_DEPTH_EMBEDDED: usize = 16;
/// Device: 32 levels, four times the deepest MPD schema path.
const DASH_MAX_DEPTH_DEVICE: usize = 32;
/// Server: 32 levels, the value the origin always used.
const DASH_MAX_DEPTH_SERVER: usize = 32;
/// Headend: 64 levels for vendor extensions nested under the schema.
const DASH_MAX_DEPTH_HEADEND: usize = 64;
/// Embedded: 25 000 elements, a long DVR timeline. Provisional until measured on armv7/wasm32 (#4766).
const DASH_MAX_ELEMENTS_EMBEDDED: usize = 25_000;
/// Device: 50 000 elements, a multi-hour DVR timeline.
const DASH_MAX_ELEMENTS_DEVICE: usize = 50_000;
/// Server: 100 000 elements, the value the origin always used.
const DASH_MAX_ELEMENTS_SERVER: usize = 100_000;
/// Headend: 400 000 elements across many programmes.
const DASH_MAX_ELEMENTS_HEADEND: usize = 400_000;
/// Embedded: 8 KiB, room for a long PSSH attribute, so no real MPD is refused. Provisional until measured on armv7/wasm32 (#4766).
const DASH_MAX_ATTRIBUTE_BYTES_EMBEDDED: usize = 8192;
/// Device: 8 KiB, room for a long PSSH attribute.
const DASH_MAX_ATTRIBUTE_BYTES_DEVICE: usize = 8192;
/// Server: 8 KiB, the value the origin always used.
const DASH_MAX_ATTRIBUTE_BYTES_SERVER: usize = 8192;
/// Headend: 32 KiB for vendor attributes carrying whole PSSH sets.
const DASH_MAX_ATTRIBUTE_BYTES_HEADEND: usize = 32_768;
/// Embedded: 64 attributes on one element, several times the schema's widest. Provisional until measured on armv7/wasm32 (#4766).
const DASH_MAX_ATTRIBUTES_EMBEDDED: usize = 64;
/// Device: 128 attributes on one element.
const DASH_MAX_ATTRIBUTES_DEVICE: usize = 128;
/// Server: 256 attributes on one element, the value the origin always used.
const DASH_MAX_ATTRIBUTES_SERVER: usize = 256;
/// Headend: 1024 attributes for vendor-extended elements.
const DASH_MAX_ATTRIBUTES_HEADEND: usize = 1024;
/// Embedded: 128 periods, a day of ad-inserted programme breaks. Provisional until measured on armv7/wasm32 (#4766).
const DASH_MAX_PERIODS_EMBEDDED: usize = 128;
/// Device: 512 periods, several days of ad-inserted breaks.
const DASH_MAX_PERIODS_DEVICE: usize = 512;
/// Server: 1000 periods, the value the origin always used.
const DASH_MAX_PERIODS_SERVER: usize = 1000;
/// Headend: 4096 periods across a long multi-programme DVR window.
const DASH_MAX_PERIODS_HEADEND: usize = 4096;
/// Embedded: 64 adaptation sets in a period, video plus many languages. Provisional until measured on armv7/wasm32 (#4766).
const DASH_MAX_ADAPTATION_SETS_EMBEDDED: usize = 64;
/// Device: 256 adaptation sets in a period.
const DASH_MAX_ADAPTATION_SETS_DEVICE: usize = 256;
/// Server: 1000 adaptation sets in a period, the value the origin always used.
const DASH_MAX_ADAPTATION_SETS_SERVER: usize = 1000;
/// Headend: 4096 adaptation sets in a period.
const DASH_MAX_ADAPTATION_SETS_HEADEND: usize = 4096;
/// Embedded: 64 representations in an adaptation set, far above an ABR ladder. Provisional until measured on armv7/wasm32 (#4766).
const DASH_MAX_REPRESENTATIONS_EMBEDDED: usize = 64;
/// Device: 256 representations in an adaptation set.
const DASH_MAX_REPRESENTATIONS_DEVICE: usize = 256;
/// Server: 1000 representations in an adaptation set, the value the origin always used.
const DASH_MAX_REPRESENTATIONS_SERVER: usize = 1000;
/// Headend: 4096 representations in an adaptation set.
const DASH_MAX_REPRESENTATIONS_HEADEND: usize = 4096;
/// Embedded: 25 000 `S` entries, over 13 hours of irregular 2 s segments. Provisional until measured on armv7/wasm32 (#4766).
const DASH_MAX_TIMELINE_ENTRIES_EMBEDDED: usize = 25_000;
/// Device: 50 000 `S` entries, over a day of irregular 2 s segments.
const DASH_MAX_TIMELINE_ENTRIES_DEVICE: usize = 50_000;
/// Server: 100 000 `S` entries, the value the origin always used.
const DASH_MAX_TIMELINE_ENTRIES_SERVER: usize = 100_000;
/// Headend: 400 000 `S` entries for week-long DVR timelines.
const DASH_MAX_TIMELINE_ENTRIES_HEADEND: usize = 400_000;
/// Embedded: 16 BaseURL alternates, several CDNs. Provisional until measured on armv7/wasm32 (#4766).
const DASH_MAX_BASE_URLS_EMBEDDED: usize = 16;
/// Device: 32 BaseURL alternates.
const DASH_MAX_BASE_URLS_DEVICE: usize = 32;
/// Server: 64 BaseURL alternates, the value the origin always used.
const DASH_MAX_BASE_URLS_SERVER: usize = 64;
/// Headend: 256 BaseURL alternates.
const DASH_MAX_BASE_URLS_HEADEND: usize = 256;
/// Embedded: 25 000 SegmentURLs, over 13 hours of 2 s segments. Provisional until measured on armv7/wasm32 (#4766).
const DASH_MAX_SEGMENT_URLS_EMBEDDED: usize = 25_000;
/// Device: 50 000 SegmentURLs, over a day of 2 s segments.
const DASH_MAX_SEGMENT_URLS_DEVICE: usize = 50_000;
/// Server: 100 000 SegmentURLs, the value the origin always used.
const DASH_MAX_SEGMENT_URLS_SERVER: usize = 100_000;
/// Headend: 400 000 SegmentURLs for week-long lists.
const DASH_MAX_SEGMENT_URLS_HEADEND: usize = 400_000;

impl Limits {
    /// The [`broadcast_core::Profile`] preset, replaceable through its `with_*`
    /// setters.
    #[must_use]
    pub fn for_profile(profile: broadcast_core::Profile) -> Self {
        Self {
            max_bytes: profile.select(
                DASH_MAX_BYTES_EMBEDDED,
                DASH_MAX_BYTES_DEVICE,
                DASH_MAX_BYTES_SERVER,
                DASH_MAX_BYTES_HEADEND,
            ),
            max_depth: profile.select(
                DASH_MAX_DEPTH_EMBEDDED,
                DASH_MAX_DEPTH_DEVICE,
                DASH_MAX_DEPTH_SERVER,
                DASH_MAX_DEPTH_HEADEND,
            ),
            max_elements: profile.select(
                DASH_MAX_ELEMENTS_EMBEDDED,
                DASH_MAX_ELEMENTS_DEVICE,
                DASH_MAX_ELEMENTS_SERVER,
                DASH_MAX_ELEMENTS_HEADEND,
            ),
            max_attribute_bytes: profile.select(
                DASH_MAX_ATTRIBUTE_BYTES_EMBEDDED,
                DASH_MAX_ATTRIBUTE_BYTES_DEVICE,
                DASH_MAX_ATTRIBUTE_BYTES_SERVER,
                DASH_MAX_ATTRIBUTE_BYTES_HEADEND,
            ),
            max_attributes: profile.select(
                DASH_MAX_ATTRIBUTES_EMBEDDED,
                DASH_MAX_ATTRIBUTES_DEVICE,
                DASH_MAX_ATTRIBUTES_SERVER,
                DASH_MAX_ATTRIBUTES_HEADEND,
            ),
            max_periods: profile.select(
                DASH_MAX_PERIODS_EMBEDDED,
                DASH_MAX_PERIODS_DEVICE,
                DASH_MAX_PERIODS_SERVER,
                DASH_MAX_PERIODS_HEADEND,
            ),
            max_adaptation_sets: profile.select(
                DASH_MAX_ADAPTATION_SETS_EMBEDDED,
                DASH_MAX_ADAPTATION_SETS_DEVICE,
                DASH_MAX_ADAPTATION_SETS_SERVER,
                DASH_MAX_ADAPTATION_SETS_HEADEND,
            ),
            max_representations: profile.select(
                DASH_MAX_REPRESENTATIONS_EMBEDDED,
                DASH_MAX_REPRESENTATIONS_DEVICE,
                DASH_MAX_REPRESENTATIONS_SERVER,
                DASH_MAX_REPRESENTATIONS_HEADEND,
            ),
            max_timeline_entries: profile.select(
                DASH_MAX_TIMELINE_ENTRIES_EMBEDDED,
                DASH_MAX_TIMELINE_ENTRIES_DEVICE,
                DASH_MAX_TIMELINE_ENTRIES_SERVER,
                DASH_MAX_TIMELINE_ENTRIES_HEADEND,
            ),
            max_base_urls: profile.select(
                DASH_MAX_BASE_URLS_EMBEDDED,
                DASH_MAX_BASE_URLS_DEVICE,
                DASH_MAX_BASE_URLS_SERVER,
                DASH_MAX_BASE_URLS_HEADEND,
            ),
            max_segment_urls: profile.select(
                DASH_MAX_SEGMENT_URLS_EMBEDDED,
                DASH_MAX_SEGMENT_URLS_DEVICE,
                DASH_MAX_SEGMENT_URLS_SERVER,
                DASH_MAX_SEGMENT_URLS_HEADEND,
            ),
        }
    }

    /// Replace [`Self::max_bytes`].
    #[must_use]
    pub fn with_max_bytes(mut self, max_bytes: usize) -> Self {
        self.max_bytes = max_bytes;
        self
    }

    /// Replace [`Self::max_depth`].
    #[must_use]
    pub fn with_max_depth(mut self, max_depth: usize) -> Self {
        self.max_depth = max_depth;
        self
    }

    /// Replace [`Self::max_elements`].
    #[must_use]
    pub fn with_max_elements(mut self, max_elements: usize) -> Self {
        self.max_elements = max_elements;
        self
    }

    /// Replace [`Self::max_attribute_bytes`].
    #[must_use]
    pub fn with_max_attribute_bytes(mut self, max_attribute_bytes: usize) -> Self {
        self.max_attribute_bytes = max_attribute_bytes;
        self
    }

    /// Replace [`Self::max_attributes`].
    #[must_use]
    pub fn with_max_attributes(mut self, max_attributes: usize) -> Self {
        self.max_attributes = max_attributes;
        self
    }

    /// Replace [`Self::max_periods`].
    #[must_use]
    pub fn with_max_periods(mut self, max_periods: usize) -> Self {
        self.max_periods = max_periods;
        self
    }

    /// Replace [`Self::max_adaptation_sets`].
    #[must_use]
    pub fn with_max_adaptation_sets(mut self, max_adaptation_sets: usize) -> Self {
        self.max_adaptation_sets = max_adaptation_sets;
        self
    }

    /// Replace [`Self::max_representations`].
    #[must_use]
    pub fn with_max_representations(mut self, max_representations: usize) -> Self {
        self.max_representations = max_representations;
        self
    }

    /// Replace [`Self::max_timeline_entries`].
    #[must_use]
    pub fn with_max_timeline_entries(mut self, max_timeline_entries: usize) -> Self {
        self.max_timeline_entries = max_timeline_entries;
        self
    }

    /// Replace [`Self::max_base_urls`].
    #[must_use]
    pub fn with_max_base_urls(mut self, max_base_urls: usize) -> Self {
        self.max_base_urls = max_base_urls;
        self
    }

    /// Replace [`Self::max_segment_urls`].
    #[must_use]
    pub fn with_max_segment_urls(mut self, max_segment_urls: usize) -> Self {
        self.max_segment_urls = max_segment_urls;
        self
    }
}

#[cfg(test)]
mod preset_tests {
    use super::*;
    use broadcast_core::Profile;

    #[test]
    fn server_and_headend_literals_are_pinned() {
        let server = Limits::for_profile(Profile::Server);
        assert_eq!(
            server,
            Limits {
                max_bytes: 4 << 20,
                max_depth: 32,
                max_elements: 100_000,
                max_attribute_bytes: 8192,
                max_attributes: 256,
                max_periods: 1000,
                max_adaptation_sets: 1000,
                max_representations: 1000,
                max_timeline_entries: 100_000,
                max_base_urls: 64,
                max_segment_urls: 100_000,
            }
        );
        let headend = Limits::for_profile(Profile::Headend);
        assert_eq!(headend.max_bytes, 16 << 20);
        assert_eq!(headend.max_timeline_entries, 400_000);
        assert_eq!(headend.max_periods, 4096);
    }

    #[test]
    fn every_profile_reads_a_real_document() {
        for profile in Profile::ALL {
            let limits = Limits::for_profile(profile);
            assert!(limits.max_bytes >= 4 << 20, "{profile:?}");
            assert!(limits.max_attribute_bytes >= 8192, "{profile:?}");
        }
    }

    #[test]
    fn capacities_grow_with_the_profile() {
        let all = Profile::ALL.map(Limits::for_profile);
        let fields: [fn(&Limits) -> usize; 11] = [
            |l| l.max_bytes,
            |l| l.max_depth,
            |l| l.max_elements,
            |l| l.max_attribute_bytes,
            |l| l.max_attributes,
            |l| l.max_periods,
            |l| l.max_adaptation_sets,
            |l| l.max_representations,
            |l| l.max_timeline_entries,
            |l| l.max_base_urls,
            |l| l.max_segment_urls,
        ];
        for field in fields {
            let v = all.map(|l| field(&l));
            assert!(v.windows(2).all(|w| w[0] <= w[1]), "{v:?}");
        }
    }

    #[test]
    fn setters_replace_one_field() {
        let limits = Limits::for_profile(Profile::Device).with_max_segment_urls(7);
        assert_eq!(limits.max_segment_urls, 7);
        assert_eq!(limits.max_bytes, 4 << 20);
    }
}
