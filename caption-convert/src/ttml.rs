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
//! - **WebVTT only**: the `xml:id` as the cue identifier, region
//!   `tts:origin`/`tts:extent` in percent as `position`/`line`/`size`, and
//!   `tts:textAlign` as `align`, following the W3C "Mapping Between TTML and
//!   WebVTT" positioning rules
//!   (`private/specs-verified/w3c/specs/w3c_ttml_webvtt_mapping.html`,
//!   "Mapping Positioning Information"). `tts:displayAlign` has no defined
//!   mapping there and is reported, not guessed.
//!
//! Everything else (colours, fonts, ruby annotations, span timing, hidden
//! content, justified text, non-percent regions, SRT placement) is a typed
//! entry in the [`ConversionReport`].

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use broadcast_common::xml_chars::XmlLimits;
use timed_metadata::{MediaTime, PTS_HZ};
use ttml_subtitle::Document;
use ttml_subtitle::flatten::{Paragraph, Percent, RegionGeometry, Run, TextAlign, flatten};

use crate::cue::Cue;
use crate::error::Error;
use crate::report::{ConversionReport, Converted, Feature};
use crate::srt::format_srt_timestamp;
use crate::text::escape_payload;
use crate::writer::format_timestamp;

const NANOS_PER_SECOND: u128 = 1_000_000_000;
const HALF_SECOND_NANOS: u128 = NANOS_PER_SECOND / 2;
const PERCENT_MAX_THOUSANDTHS: i64 = 100_000;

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
    let scaled = ns
        .checked_mul(u128::from(PTS_HZ))?
        .checked_add(HALF_SECOND_NANOS)?
        / NANOS_PER_SECOND;
    u64::try_from(scaled).ok()
}

/// Parse `xml` as TTML / IMSC and flatten it to cues.
///
/// `limits` bounds the XML read (the caller's numbers, as for
/// [`ttml_subtitle::Document::parse_str`]).
///
/// # Errors
///
/// [`Error::Ttml`] if the XML does not parse, or the document is on a clock
/// time base or SMPTE drop-frame timecode (no media timeline to read it on).
pub fn parse_ttml(xml: &str, limits: XmlLimits) -> Result<TtmlCues, Error> {
    let doc = Document::parse_str(xml, limits)?;
    let flat = flatten(&doc)?;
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
        start: MediaTime(start),
        end: MediaTime(end),
        id: p.xml_id,
        lines: p.lines.into_iter().filter(|l| !l.is_empty()).collect(),
        text_align: p.text_align,
        region: p.region,
    })
}

fn in_viewport(p: Percent) -> bool {
    (0..=PERCENT_MAX_THOUSANDTHS).contains(&p.thousandths())
}

fn webvtt_align(a: TextAlign) -> Option<&'static str> {
    match a {
        TextAlign::Start => Some("start"),
        TextAlign::Left => Some("left"),
        TextAlign::Center => Some("center"),
        TextAlign::End => Some("end"),
        TextAlign::Right => Some("right"),
        _ => None,
    }
}

fn webvtt_settings(cue: &StyledCue, report: &mut ConversionReport) -> String {
    let id = cue.id.as_deref();
    let mut out = String::new();
    let mut push = |s: String| {
        out.push(' ');
        out.push_str(&s);
    };
    let mut placed = false;
    if let Some(region) = &cue.region {
        if let Some((x, y)) = region.origin {
            if in_viewport(x) && in_viewport(y) {
                push(format!("position:{x}"));
                push(format!("line:{y}"));
                placed = true;
            } else {
                report.record(Feature::PlacementOutOfRange, id);
            }
        }
        if let Some((w, _)) = region.extent {
            if in_viewport(w) {
                push(format!("size:{w}"));
                placed = true;
            } else {
                report.record(Feature::PlacementOutOfRange, id);
            }
        }
    }
    let align = match cue.text_align {
        Some(a) => webvtt_align(a),
        None if placed => Some("start"),
        None => None,
    };
    if let Some(a) = align {
        push(format!("align:{a}"));
    }
    out
}

fn tagged(lines: &[Vec<Run>], escape: bool) -> Vec<String> {
    lines
        .iter()
        .map(|line| {
            let mut s = String::new();
            for run in line {
                let text = if escape {
                    escape_payload(&run.text)
                } else {
                    run.text.clone()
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
                text.push_str(id);
                text.push('\n');
            }
            text.push_str(&format!(
                "{} --> {}{}\n",
                format_timestamp(cue.start),
                format_timestamp(cue.end),
                webvtt_settings(cue, &mut report)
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
pub fn ttml_to_webvtt(xml: &str, limits: XmlLimits) -> Result<Converted, Error> {
    Ok(parse_ttml(xml, limits)?.to_webvtt())
}

/// TTML / IMSC 1.1 Text to SRT. See the module docs.
///
/// # Errors
///
/// As [`parse_ttml`].
pub fn ttml_to_srt(xml: &str, limits: XmlLimits) -> Result<Converted, Error> {
    Ok(parse_ttml(xml, limits)?.to_srt())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ticks_round_to_nearest() {
        assert_eq!(ticks(NANOS_PER_SECOND), Some(u64::from(PTS_HZ)));
        assert_eq!(ticks(5_555), Some(0));
        assert_eq!(ticks(5_556), Some(1));
    }
}
