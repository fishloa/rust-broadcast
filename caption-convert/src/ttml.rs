//! TTML2 / IMSC 1.1 Text as a **source**: TTML -> WebVTT and TTML -> SRT
//! (feature `ttml`).
//!
//! The document is parsed and flattened by `ttml-subtitle` (the workspace's one
//! TTML reader: timing containers, `ttp:` frame/tick rates, referential
//! styling, whitespace, `<br/>`); this module turns each flattened paragraph
//! into a [`StyledCue`] and writes it.
//!
//! # What carries
//!
//! - **Timing**: exact to the 90 kHz [`MediaTime`] grid (rounded to nearest).
//! - **Text and line breaks**, one cue per `<p>`; overlapping paragraphs stay
//!   overlapping cues (WebVTT allows it; SRT output keeps them in start order,
//!   as every other source in this crate does).
//! - **Bold / italic / underline** (`tts:fontWeight`, `tts:fontStyle`,
//!   `tts:textDecoration`) as `<b>` / `<i>` / `<u>`.
//! - **WebVTT only**: the `xml:id` as the cue identifier (WebVTT's cue
//!   identifier is any line without `-->`, which an `xml:id` never holds).
//!
//! Everything else (colours, fonts, ruby annotations, span timing, hidden
//! content, justified text, region placement, text alignment) is a typed
//! entry in the [`ConversionReport`].

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use broadcast_common::clock33::PTS_HZ;
use broadcast_common::xml_chars::XmlLimits;
use timed_metadata::MediaTime;
use ttml_subtitle::Document;
use ttml_subtitle::flatten::{FlattenLimits, Paragraph, RegionGeometry, Run, TextAlign, flatten};

use crate::cue::Cue;
use crate::error::Error;
use crate::report::{ConversionReport, Converted, Feature};
use crate::srt::format_srt_timestamp;
use crate::text::{escape_payload, normalize_line_endings, payload_lines};
use crate::writer::format_timestamp;

const NANOS_PER_SECOND: u128 = 1_000_000_000;

/// One caption: its interval and styled content.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct StyledCue {
    /// Start.
    pub start: MediaTime,
    /// End (after `start`).
    pub end: MediaTime,
    /// The paragraph's `xml:id`.
    pub id: Option<String>,
    /// Lines of styled runs.
    pub lines: Vec<Vec<Run>>,
    /// The effective `tts:textAlign`, when the document states one.
    pub text_align: Option<TextAlign>,
    /// The region it flows into, when it names one.
    pub region: Option<RegionGeometry>,
}

impl StyledCue {
    /// The text with the styling removed, lines joined with `\n`.
    #[must_use]
    pub fn plain_text(&self) -> String {
        let mut out = String::new();
        for (i, line) in self.lines.iter().enumerate() {
            if i > 0 {
                out.push('\n');
            }
            for run in line {
                out.push_str(&run.text);
            }
        }
        out
    }
}

/// A TTML document read as cues.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct TtmlCues {
    /// The cues, in start order.
    pub cues: Vec<StyledCue>,
    /// What reading the document could not carry.
    pub report: ConversionReport,
}

fn ticks(ns: u128) -> Option<u64> {
    let scaled = ns.checked_mul(u128::from(PTS_HZ))?;
    let (quotient, rest) = (scaled / NANOS_PER_SECOND, scaled % NANOS_PER_SECOND);
    u64::try_from(quotient + u128::from(rest >= NANOS_PER_SECOND - rest)).ok()
}

/// Embedded: a short style chain on a small device. Provisional until measured (#4834): a TTML conversion would exercise it.
const TTML_MAX_STYLE_DEPTH_EMBEDDED: usize = 8;
/// Device: one service's style graph.
const TTML_MAX_STYLE_DEPTH_DEVICE: usize = 16;
/// Server: a caption file from an unknown publisher.
const TTML_MAX_STYLE_DEPTH_SERVER: usize = 32;
/// Headend: the deepest chain a full EPG caption set carries.
const TTML_MAX_STYLE_DEPTH_HEADEND: usize = 64;

/// The caller's bounds for reading TTML: the XML read and, separately, how
/// deep a chain of `style` references is followed.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct TtmlLimits {
    /// Bounds on the XML read, as for [`ttml_subtitle::Document::parse_str`].
    pub xml: XmlLimits,
    /// Bounds on flattening the document to cues: the deepest chain of
    /// `style` references followed (a deeper one is cut and reported).
    pub flatten: FlattenLimits,
}

impl TtmlLimits {
    /// The [`broadcast_core::Profile`] preset: every field is a documented constant of
    /// this module, replaceable through its `with_*` setter.
    #[must_use]
    pub const fn for_profile(profile: broadcast_core::Profile) -> Self {
        Self {
            xml: XmlLimits::for_profile(profile),
            flatten: FlattenLimits::for_profile(profile).with_max_style_depth(profile.select(
                TTML_MAX_STYLE_DEPTH_EMBEDDED,
                TTML_MAX_STYLE_DEPTH_DEVICE,
                TTML_MAX_STYLE_DEPTH_SERVER,
                TTML_MAX_STYLE_DEPTH_HEADEND,
            )),
        }
    }

    /// Replace [`Self::xml`].
    #[must_use]
    pub const fn with_xml(mut self, xml: XmlLimits) -> Self {
        self.xml = xml;
        self
    }

    /// Replace [`Self::flatten`].
    #[must_use]
    pub const fn with_flatten(mut self, flatten: FlattenLimits) -> Self {
        self.flatten = flatten;
        self
    }

    /// Replace `flatten.max_style_depth`, the deepest chain of `style`
    /// references followed.
    #[must_use]
    pub const fn with_max_style_depth(mut self, max_style_depth: usize) -> Self {
        self.flatten.max_style_depth = max_style_depth;
        self
    }
}

/// Parse `xml` as TTML / IMSC and flatten it to cues.
///
/// `limits` holds the caller's numbers: the XML bounds and the style-chain
/// depth, which are different units and set apart.
///
/// # Errors
///
/// [`Error::Ttml`] if the XML does not parse, or the document is on a clock
/// time base or SMPTE drop-frame timecode (no media timeline to read it on).
pub fn parse_ttml(xml: &str, limits: TtmlLimits) -> Result<TtmlCues, Error> {
    let doc = Document::parse_str(xml, limits.xml)?;
    let flat = flatten(&doc, limits.flatten)?;
    let mut report = ConversionReport::default();
    for f in &flat.findings {
        report.record_many(
            Feature::Source(f.kind),
            f.first_element.as_deref(),
            f.occurrences,
        );
    }
    let mut cues = Vec::with_capacity(flat.paragraphs.len());
    for p in flat.paragraphs {
        if let Some(cue) = styled_cue(p, &mut report) {
            cues.push(cue);
        }
    }
    Ok(TtmlCues { cues, report })
}

fn styled_cue(p: Paragraph, report: &mut ConversionReport) -> Option<StyledCue> {
    let id = p.xml_id.as_deref();
    let (Some(start), Some(end)) = (ticks(p.begin_ns), ticks(p.end_ns)) else {
        report.record(Feature::TimeOutOfRange, id);
        return None;
    };
    if end <= start {
        report.record(Feature::BelowTimeResolution, id);
        return None;
    }
    Some(StyledCue {
        start: MediaTime::from_90khz_ticks(start),
        end: MediaTime::from_90khz_ticks(end),
        id: p.xml_id,
        lines: p.lines.into_iter().filter(|l| !l.is_empty()).collect(),
        text_align: p.text_align,
        region: p.region,
    })
}

fn webvtt_report(cue: &StyledCue, report: &mut ConversionReport) {
    let id = cue.id.as_deref();
    if cue
        .region
        .as_ref()
        .is_some_and(|r| r.origin.is_some() || r.extent.is_some())
    {
        report.record(Feature::Placement, id);
    }
    if cue.text_align.is_some_and(|a| a != TextAlign::Justify) {
        report.record(Feature::TextAlignment, id);
    }
}

/// An identifier line that is one of these opens a comment, style or region
/// block, not a cue (W3C WebVTT §4.1), so a cue is never given one.
const WEBVTT_BLOCK_KEYWORDS: [&str; 3] = ["NOTE", "STYLE", "REGION"];

fn tagged(lines: &[Vec<Run>], escape: bool) -> Vec<String> {
    lines
        .iter()
        .map(|line| {
            let mut s = String::new();
            for run in line {
                let normalized = normalize_line_endings(&run.text);
                let folded = payload_lines(&normalized).collect::<Vec<_>>().join("\n");
                let text = if escape {
                    escape_payload(&folded)
                } else {
                    folded
                };
                for (on, tag) in [(run.bold, 'b'), (run.italic, 'i'), (run.underline, 'u')] {
                    if on {
                        s.push('<');
                        s.push(tag);
                        s.push('>');
                    }
                }
                s.push_str(&text);
                for (on, tag) in [(run.underline, 'u'), (run.italic, 'i'), (run.bold, 'b')] {
                    if on {
                        s.push_str("</");
                        s.push(tag);
                        s.push('>');
                    }
                }
            }
            s
        })
        .filter(|l| !l.is_empty())
        .collect()
}

impl TtmlCues {
    /// The cues as a WebVTT document.
    #[must_use]
    pub fn to_webvtt(&self) -> Converted {
        let mut report = self.report.clone();
        let mut text = String::from("WEBVTT\n\n");
        for cue in &self.cues {
            if let Some(id) = &cue.id {
                if WEBVTT_BLOCK_KEYWORDS.contains(&id.as_str()) {
                    report.record(Feature::Identifier, Some(id));
                } else {
                    text.push_str(id);
                    text.push('\n');
                }
            }
            webvtt_report(cue, &mut report);
            text.push_str(&format!(
                "{} --> {}
",
                format_timestamp(cue.start),
                format_timestamp(cue.end)
            ));
            for line in tagged(&cue.lines, true) {
                text.push_str(&line);
                text.push('\n');
            }
            text.push('\n');
        }
        Converted { text, report }
    }

    /// The cues as an SRT document: text and `<b>`/`<i>`/`<u>` only.
    #[must_use]
    pub fn to_srt(&self) -> Converted {
        let mut report = self.report.clone();
        let mut text = String::new();
        for (n, cue) in self.cues.iter().enumerate() {
            let id = cue.id.as_deref();
            if cue
                .region
                .as_ref()
                .is_some_and(|r| r.origin.is_some() || r.extent.is_some())
            {
                report.record(Feature::Placement, id);
            }
            if cue.text_align.is_some_and(|a| a != TextAlign::Justify) {
                report.record(Feature::TextAlignment, id);
            }
            if cue.id.is_some() {
                report.record(Feature::Identifier, id);
            }
            text.push_str(&format!(
                "{}\n{} --> {}\n",
                n + 1,
                format_srt_timestamp(cue.start),
                format_srt_timestamp(cue.end)
            ));
            for line in tagged(&cue.lines, false) {
                text.push_str(&line);
                text.push('\n');
            }
            text.push('\n');
        }
        Converted { text, report }
    }

    /// The cues as plain [`Cue`]s (no styling, no placement).
    #[must_use]
    pub fn plain_cues(&self) -> Vec<Cue> {
        self.cues
            .iter()
            .map(|c| Cue {
                start: c.start,
                end: c.end,
                text: c.plain_text(),
            })
            .collect()
    }
}

/// TTML / IMSC 1.1 Text to WebVTT. See the module docs for what carries and
/// what the returned report lists.
///
/// # Errors
///
/// As [`parse_ttml`].
pub fn ttml_to_webvtt(xml: &str, limits: TtmlLimits) -> Result<Converted, Error> {
    Ok(parse_ttml(xml, limits)?.to_webvtt())
}

/// TTML / IMSC 1.1 Text to SRT. See the module docs.
///
/// # Errors
///
/// As [`parse_ttml`].
pub fn ttml_to_srt(xml: &str, limits: TtmlLimits) -> Result<Converted, Error> {
    Ok(parse_ttml(xml, limits)?.to_srt())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ticks_round_to_nearest() {
        assert_eq!(ticks(NANOS_PER_SECOND), Some(PTS_HZ));
        assert_eq!(ticks(5_555), Some(0));
        assert_eq!(ticks(5_556), Some(1));
    }

    #[test]
    fn ttml_presets_pin_the_server_and_headend_values() {
        use broadcast_core::Profile;
        let server = TtmlLimits::for_profile(Profile::Server);
        assert_eq!(server.flatten.max_style_depth, 32);
        assert_eq!(server.xml, XmlLimits::for_profile(Profile::Server));
        let headend = TtmlLimits::for_profile(Profile::Headend);
        assert_eq!(headend.flatten.max_style_depth, 64);
    }

    #[test]
    fn ttml_caps_grow_with_the_profile() {
        use broadcast_core::Profile;
        let depths = Profile::ALL.map(|p| TtmlLimits::for_profile(p).flatten.max_style_depth);
        assert!(depths.windows(2).all(|w| w[0] <= w[1]));
    }
}
