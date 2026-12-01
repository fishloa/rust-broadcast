//! The record of what a lossy conversion did not carry, so a caller can
//! inspect it rather than discover it in the output (feature `ttml`).

use alloc::string::{String, ToString};
use alloc::vec::Vec;
use ttml_subtitle::flatten::FindingKind;

/// One thing a conversion did not carry or had to decide.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Feature {
    /// Something the TTML source had that the flatten step could not carry
    /// (timing it could not resolve, ruby, styles, hidden content, ...).
    Source(FindingKind),
    /// Region position or size, which the target has no setting for (SRT).
    Placement,
    /// A region geometry the target mapping does not define a value for
    /// (outside the viewport).
    PlacementOutOfRange,
    /// `tts:textAlign` the target has no alignment for (SRT; WebVTT for
    /// justified text).
    TextAlignment,
    /// The paragraph's `xml:id`, which SRT has no place for.
    Identifier,
    /// A cue whose start and end fall on the same 90 kHz tick.
    BelowTimeResolution,
    /// A time past what a 90 kHz `u64` instant holds.
    TimeOutOfRange,
    /// A WebVTT construct with no IMSC counterpart in this conversion: a cue
    /// identifier, cue settings, or a `NOTE`/`STYLE`/`REGION` block.
    SourceConstruct,
    /// A cue with no position information from its source, written into the
    /// default region.
    PlacementUnavailable,
}

impl Feature {
    /// Label for the #204 convention.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Feature::Source(kind) => kind.name(),
            Feature::Placement => "placement",
            Feature::PlacementOutOfRange => "placement-out-of-range",
            Feature::TextAlignment => "text-alignment",
            Feature::Identifier => "identifier",
            Feature::BelowTimeResolution => "below-time-resolution",
            Feature::TimeOutOfRange => "time-out-of-range",
            Feature::SourceConstruct => "source-construct",
            Feature::PlacementUnavailable => "placement-unavailable",
        }
    }
}
broadcast_core::impl_spec_display!(Feature);

/// A [`Feature`] with how often it happened and where it first did.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ReportItem {
    /// What was not carried.
    pub feature: Feature,
    /// How many times.
    pub occurrences: usize,
    /// The `xml:id` of the first element it happened on, when it had one.
    pub first_element: Option<String>,
}

/// Everything a conversion left out. Empty means nothing was lost.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct ConversionReport {
    /// One item per distinct [`Feature`], in the order first met.
    pub items: Vec<ReportItem>,
}

impl ConversionReport {
    /// True when nothing was dropped.
    #[must_use]
    pub fn is_lossless(&self) -> bool {
        self.items.is_empty()
    }

    /// The item for `feature`, if it happened.
    #[must_use]
    pub fn get(&self, feature: Feature) -> Option<&ReportItem> {
        self.items.iter().find(|i| i.feature == feature)
    }

    pub(crate) fn record(&mut self, feature: Feature, element: Option<&str>) {
        self.record_many(feature, element, 1);
    }

    pub(crate) fn record_many(&mut self, feature: Feature, element: Option<&str>, n: usize) {
        if let Some(item) = self.items.iter_mut().find(|i| i.feature == feature) {
            item.occurrences += n;
            return;
        }
        self.items.push(ReportItem {
            feature,
            occurrences: n,
            first_element: element.map(ToString::to_string),
        });
    }
}

/// A converted document and what it left out.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Converted {
    /// The document text.
    pub text: String,
    /// What the conversion did not carry.
    pub report: ConversionReport,
}
