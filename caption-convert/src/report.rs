//! The record of what a lossy conversion did not carry, so a caller can
//! inspect it rather than discover it in the output.

use alloc::string::{String, ToString};
use alloc::vec::Vec;
#[cfg(feature = "ttml")]
use ttml_subtitle::flatten::FindingKind;

/// One thing a conversion did not carry or had to decide.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Feature {
    /// Something the TTML source had that the flatten step could not carry
    /// (timing it could not resolve, ruby, styles, hidden content, ...).
    #[cfg(feature = "ttml")]
    Source(FindingKind),
    /// Where on screen the source put the text (TTML region `tts:origin` and
    /// `tts:extent`, a CEA-608 row and column, a CEA-708 window anchor, a
    /// Teletext row), which no published specification maps to the target's
    /// cue settings (WebVTT) or which the target has no setting for (SRT).
    Placement,
    /// `tts:textAlign`, dropped for the same reason as [`Feature::Placement`].
    TextAlignment,
    /// The paragraph's `xml:id`, which SRT has no place for, or which is
    /// `NOTE`, `STYLE` or `REGION` and would make a WebVTT reader take the cue
    /// for a comment, style or region block.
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
    /// The source's PTS stepped back: the open cue was closed at the last
    /// time seen before the step and the cues after it continue from that
    /// time, so the output stays in time order. Counted once per step.
    TimelineDiscontinuity,
    /// Text styling (CEA-608 italics, underline, colour; CEA-708 pen
    /// attributes; Teletext colour, flash and size control codes) the target
    /// has no carriage for; only the plain text is written. Counted per cue
    /// (per control code for Teletext).
    Style,
    /// A character that could not be mapped: a Teletext byte that failed its
    /// odd-parity check, written as U+FFFD.
    UnmappableCharacter,
    /// A CEA-708 `DLY` (delay) or `DLC` (delay cancel) command, whose timing
    /// effect is not applied, so a cue can start earlier than the source
    /// shows it. Counted per command.
    DelayIgnored,
}

impl Feature {
    /// Label for the #204 convention.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            #[cfg(feature = "ttml")]
            Feature::Source(kind) => kind.name(),
            Feature::Placement => "placement",
            Feature::TextAlignment => "text-alignment",
            Feature::Identifier => "identifier",
            Feature::BelowTimeResolution => "below-time-resolution",
            Feature::TimeOutOfRange => "time-out-of-range",
            Feature::SourceConstruct => "source-construct",
            Feature::PlacementUnavailable => "placement-unavailable",
            Feature::TimelineDiscontinuity => "timeline-discontinuity",
            Feature::Style => "style",
            Feature::UnmappableCharacter => "unmappable-character",
            Feature::DelayIgnored => "delay-ignored",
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

    #[cfg(all(feature = "ttml", any(feature = "cc-data", feature = "teletext")))]
    pub(crate) fn merge(&mut self, other: ConversionReport) {
        for item in other.items {
            if let Some(mine) = self.items.iter_mut().find(|i| i.feature == item.feature) {
                mine.occurrences += item.occurrences;
            } else {
                self.items.push(item);
            }
        }
    }

    pub(crate) fn record(&mut self, feature: Feature, element: Option<&str>) {
        self.record_many(feature, element, 1);
    }

    pub(crate) fn record_many(&mut self, feature: Feature, element: Option<&str>, n: usize) {
        if n == 0 {
            return;
        }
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

#[cfg(any(feature = "cc-data", feature = "teletext"))]
pub(crate) fn converted(
    mut report: ConversionReport,
    cues: &[crate::Cue],
    write: fn(&[crate::Cue]) -> String,
) -> Converted {
    report.record_many(Feature::Placement, None, cues.len());
    Converted {
        text: write(cues),
        report,
    }
}
