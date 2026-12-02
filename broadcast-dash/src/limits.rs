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
