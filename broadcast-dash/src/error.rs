//! Typed errors for MPD parsing.

use broadcast_core::impl_spec_display;
use thiserror::Error;

/// Which bound of [`crate::limits::Limits`] was exceeded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Limit {
    /// Document size in bytes.
    InputBytes,
    /// Element nesting depth.
    Depth,
    /// Total element count.
    Elements,
    /// Length of one attribute value.
    AttributeBytes,
    /// Attributes on one element.
    Attributes,
    /// `Period` count.
    Periods,
    /// `AdaptationSet` count in one Period.
    AdaptationSets,
    /// `Representation` count in one AdaptationSet.
    Representations,
    /// `S` entries in one `SegmentTimeline`.
    TimelineEntries,
    /// `BaseURL` alternates on one level.
    BaseUrls,
    /// `SegmentURL` entries in one `SegmentList`.
    SegmentUrls,
}

impl Limit {
    /// Stable snake_case label.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::InputBytes => "input_bytes",
            Self::Depth => "depth",
            Self::Elements => "elements",
            Self::AttributeBytes => "attribute_bytes",
            Self::Attributes => "attributes",
            Self::Periods => "periods",
            Self::AdaptationSets => "adaptation_sets",
            Self::Representations => "representations",
            Self::TimelineEntries => "timeline_entries",
            Self::BaseUrls => "base_urls",
            Self::SegmentUrls => "segment_urls",
        }
    }
}
impl_spec_display!(Limit);

impl Limit {
    fn from_xml(exceeded: &broadcast_core::error::LimitExceeded) -> Self {
        use broadcast_common::xml_chars::XmlLimit;
        let what = exceeded.what;
        if what == XmlLimit::Depth.name() {
            Self::Depth
        } else if what == XmlLimit::Elements.name() {
            Self::Elements
        } else if what == XmlLimit::AttributeBytes.name() {
            Self::AttributeBytes
        } else if what == XmlLimit::Attributes.name() {
            Self::Attributes
        } else {
            Self::InputBytes
        }
    }
}

impl From<broadcast_common::xml_chars::XmlCharError> for MpdError {
    /// A character-data or namespace failure, at the position the caller
    /// that raised it reports (the pull reader's own offset).
    fn from(e: broadcast_common::xml_chars::XmlCharError) -> Self {
        Self::Xml {
            pos: 0,
            message: e.to_string(),
        }
    }
}

impl From<broadcast_common::xml::XmlError> for MpdError {
    fn from(e: broadcast_common::xml::XmlError) -> Self {
        use broadcast_common::xml::XmlError;
        match e {
            XmlError::InvalidUtf8 { valid_up_to, .. } => Self::InvalidUtf8 { valid_up_to },
            XmlError::NotWellFormed {
                position, message, ..
            } => Self::Xml {
                pos: position,
                message,
            },
            XmlError::WrongRoot { found, .. } => Self::NotMpd { found },
            XmlError::Limit(exceeded) => Self::TooLarge {
                limit: Limit::from_xml(&exceeded),
                max: usize::try_from(exceeded.limit).unwrap_or(usize::MAX),
            },
            _ => Self::Invalid {
                what: "document",
                detail: "unrecognised XML reader failure".to_string(),
            },
        }
    }
}

/// A feature outside the read-only core's scope.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Unsupported {
    /// `MPD@type="list"` (ISO/IEC 23009-1:2026 5.3.1.4): its Periods are Linked Periods
    /// resolved through `ImportedMPD` (5.3.2.6.3), which the read-only core does not do.
    PresentationTypeList,
    /// Segment sequences: `S@k` above 1 or a `$SubNumber$` template.
    SegmentSequence,
    /// A `data:` URL used as a Segment address (5.3.9.1 b).
    DataUrl,
    /// A byte range with no last byte (`a-`).
    OpenEndedRange,
    /// A `sidx` reference that points at another `sidx`.
    HierarchicalSidx,
    /// An `Event` whose content is an XML element of another namespace.
    EventXmlPayload,
    /// An `Event` body of the DASH namespace (`SelectionInfo`,
    /// `InsertPresentation`, `ReplacePresentation`) that breaks its schema
    /// type: the Event is kept without it rather than the MPD refused.
    EventPayloadInvalid,
    /// A `Preselection` child the model does not carry: `Switching`,
    /// `RandomAccess`, `ContentPopularityRate` or `SegmentSequenceProperties`.
    RepresentationBaseChild,
    /// A `Pattern` whose `P` references another Pattern with `@ssp` (a
    /// Segment Sequence of Segment Sequences): ISO/IEC 23009-1:2026
    /// 5.3.9.7.1 case 3 describes it with a `P@p` the schema does not have
    /// and an inner `P@k` that Table 25 forbids in a Pattern referenced from
    /// another Pattern, so no layout can be derived from the edition. Open
    /// upstream as <https://github.com/MPEGGroup/DASHSchema/issues/175>.
    NestedSegmentSequencePattern,
}

impl Unsupported {
    /// Stable snake_case label.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::PresentationTypeList => "presentation_type_list",
            Self::SegmentSequence => "segment_sequence",
            Self::DataUrl => "data_url",
            Self::OpenEndedRange => "open_ended_range",
            Self::HierarchicalSidx => "hierarchical_sidx",
            Self::EventXmlPayload => "event_xml_payload",
            Self::EventPayloadInvalid => "event_payload_invalid",
            Self::RepresentationBaseChild => "representation_base_child",
            Self::NestedSegmentSequencePattern => "nested_segment_sequence_pattern",
        }
    }
}
impl_spec_display!(Unsupported);

/// Why an MPD document was rejected.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum MpdError {
    /// The bytes are not UTF-8.
    #[error("MPD is not valid UTF-8 (valid up to byte {valid_up_to})")]
    #[non_exhaustive]
    InvalidUtf8 {
        /// Length of the valid prefix.
        valid_up_to: usize,
    },
    /// The document is not well-formed XML (or uses a construct this parser
    /// refuses, such as a DOCTYPE).
    #[error("XML error at byte {pos}: {message}")]
    #[non_exhaustive]
    Xml {
        /// Byte offset where the reader stopped.
        pos: usize,
        /// What was wrong.
        message: String,
    },
    /// The root element is not `MPD` in the MPD namespace.
    #[error("document root is not an MPD in the MPD namespace (found `{found}`)")]
    #[non_exhaustive]
    NotMpd {
        /// Local name of the root element.
        found: String,
    },
    /// Serialising the model to XML failed.
    #[error("MPD write failed: {message}")]
    #[non_exhaustive]
    Write {
        /// What went wrong.
        message: String,
    },
    /// An attribute or element violates the schema rules the core relies on.
    #[error("invalid MPD: {what}: {detail}")]
    #[non_exhaustive]
    Invalid {
        /// The attribute or rule.
        what: &'static str,
        /// The offending value or an explanation.
        detail: String,
    },
    /// A hostile-input bound was exceeded.
    #[error("MPD exceeds the {limit} limit of {max}")]
    #[non_exhaustive]
    TooLarge {
        /// Which bound.
        limit: Limit,
        /// Its value.
        max: usize,
    },
    /// A feature outside the 0.1 scope.
    #[error("unsupported: {0}")]
    Unsupported(Unsupported),
}

impl MpdError {
    /// Builds [`Self::InvalidUtf8`].
    #[must_use]
    pub fn invalid_utf8(valid_up_to: usize) -> Self {
        Self::InvalidUtf8 { valid_up_to }
    }

    /// Builds [`Self::NotMpd`].
    #[must_use]
    pub fn not_mpd(found: String) -> Self {
        Self::NotMpd { found }
    }

    /// Builds [`Self::TooLarge`].
    #[must_use]
    pub fn too_large(limit: Limit, max: usize) -> Self {
        Self::TooLarge { limit, max }
    }
}
