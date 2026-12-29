//! IMSC 1.1 Text Profile as a **target** (feature `ttml`): CEA-608/708 and
//! Teletext cues, WebVTT and SRT to a TTML document.
//!
//! The cues come from the extractors this crate already has (no second
//! cue-boundary detection); the document is built as `ttml-subtitle` typed
//! elements and written by its serializer. Times are exact: `ttp:tickRate` is
//! the 90 kHz [`MediaTime`] clock and every `begin`/`end` is a tick count, so
//! a cue read back lands on the same instant.
//!
//! A CEA-608 cue carries its caption-grid [`Placement`] into a region per
//! distinct placement, in percent of the 32 x 15 cell grid (CTA-608-E §6;
//! `private/specs-verified/captions/cc-data/decode/cea608-decode.md`). A cue
//! with no placement flows into the default region and is counted in the
//! report as [`Feature::PlacementUnavailable`]; styling the extractors do not
//! surface (italics, colour, 708 pen and window attributes) is not written,
//! which the matrix states.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use timed_metadata::MediaTime;
use ttml_subtitle::Document;
use ttml_subtitle::document::{
    BodyElement, DivElement, HeadElement, IMSC11_TEXT_PROFILE, InlineContent, LayoutElement,
    PElement, RegionElement, XmlSpace,
};
use ttml_subtitle::flatten::Percent;

use crate::cue::{Cue, PlacedCue, Placement};
use crate::error::Error;
use crate::report::{ConversionReport, Converted, Feature};
use crate::srt::parse_srt;
use crate::webvtt::parse_webvtt;

const GRID_ROWS: i64 = 15;
const GRID_COLUMNS: i64 = 32;
const PERCENT_FULL: i64 = 100_000;

fn ticks(t: MediaTime) -> String {
    format!("{}t", t.ticks_90khz())
}

fn share(part: i64, whole: i64) -> Percent {
    let scaled = part * PERCENT_FULL;
    let (quotient, rest) = (scaled / whole, scaled % whole);
    Percent::from_thousandths(quotient + i64::from(rest >= whole - rest))
}

fn region_id(p: Placement) -> String {
    format!("r{}-{}-{}", p.first_row, p.first_column, p.row_count)
}

fn region(p: Placement) -> RegionElement {
    let (row, rows, col) = (
        i64::from(p.first_row),
        i64::from(p.row_count),
        i64::from(p.first_column),
    );
    let mut r = RegionElement::default();
    r.core.xml_id = Some(region_id(p));
    r.style_attributes.tts_origin = Some(format!(
        "{} {}",
        share(col, GRID_COLUMNS),
        share(row, GRID_ROWS)
    ));
    r.style_attributes.tts_extent = Some(format!(
        "{} {}",
        share(GRID_COLUMNS - col, GRID_COLUMNS),
        share(rows, GRID_ROWS)
    ));
    r.style_attributes.tts_text_align = Some("start".into());
    r.style_attributes.tts_display_align = Some("before".into());
    r
}

fn paragraph(c: &PlacedCue) -> PElement {
    let mut p = PElement::default();
    p.timing.begin = Some(ticks(c.cue.start));
    p.timing.end = Some(ticks(c.cue.end));
    p.core.xml_space = Some(XmlSpace::Preserve);
    p.binding.region = c.placement.map(region_id);
    let normalized = crate::text::normalize_line_endings(&c.cue.text);
    for (i, line) in crate::text::payload_lines(&normalized).enumerate() {
        if i > 0 {
            p.content
                .push(InlineContent::Br(alloc::boxed::Box::default()));
        }
        p.content.push(InlineContent::Text(line.to_string()));
    }
    p
}

/// Write cues as an IMSC 1.1 Text Profile document.
///
/// `language` is the document's `xml:lang` (IMSC requires one; the empty
/// string says the language is unknown). Cues keep their order; overlapping
/// cues stay overlapping paragraphs.
///
/// # Errors
///
/// [`Error::ImscWrite`] if the XML writer refuses a character in a cue.
pub fn write_imsc_text(cues: &[PlacedCue], language: &str) -> Result<Converted, Error> {
    let mut report = ConversionReport::default();
    let mut placements: Vec<Placement> = Vec::new();
    for c in cues {
        match c.placement {
            Some(p) if !placements.contains(&p) => placements.push(p),
            Some(_) => {}
            None => report.record(Feature::PlacementUnavailable, None),
        }
    }
    let mut doc = Document::new();
    doc.tt.core.xml_lang = Some(language.to_string());
    doc.tt.ttp_content_profiles = Some(IMSC11_TEXT_PROFILE.to_string());
    doc.tt.ttp_tick_rate = Some(broadcast_common::clock33::PTS_HZ.to_string());
    if !placements.is_empty() {
        let mut head = HeadElement::default();
        let mut layout = LayoutElement::default();
        layout.regions = placements.into_iter().map(region).collect();
        head.layout = Some(layout);
        doc.tt.head = Some(head);
    }
    let mut div = DivElement::default();
    div.paragraphs = cues.iter().map(paragraph).collect();
    let mut body = BodyElement::default();
    body.divs.push(div);
    doc.tt.body = Some(body);
    let text = doc.to_xml().map_err(Error::ImscWrite)?;
    Ok(Converted { text, report })
}

/// Write plain cues as an IMSC 1.1 Text Profile document (no regions).
///
/// # Errors
///
/// As [`write_imsc_text`].
pub fn imsc_text_from_cues(cues: &[Cue], language: &str) -> Result<Converted, Error> {
    let placed: Vec<PlacedCue> = cues.iter().cloned().map(PlacedCue::unplaced).collect();
    let mut out = write_imsc_text(&placed, language)?;
    out.report = ConversionReport::default();
    Ok(out)
}

/// WebVTT to IMSC 1.1 Text: the cues' timing and text. Identifiers, cue
/// settings and `NOTE`/`STYLE`/`REGION` blocks are dropped and reported as
/// [`Feature::SourceConstruct`] (this crate keeps no placement from WebVTT).
///
/// # Errors
///
/// [`parse_webvtt`]'s errors, and [`write_imsc_text`]'s.
pub fn imsc_text_from_webvtt(input: &str, language: &str) -> Result<Converted, Error> {
    let parsed = parse_webvtt(input)?;
    let mut out = imsc_text_from_cues(&parsed.cues, language)?;
    if parsed.lossy {
        out.report.record(Feature::SourceConstruct, None);
    }
    Ok(out)
}

/// SRT to IMSC 1.1 Text: lossless for the text and timing an SRT carries.
///
/// # Errors
///
/// [`parse_srt`]'s errors, and [`write_imsc_text`]'s.
pub fn imsc_text_from_srt(input: &str, language: &str) -> Result<Converted, Error> {
    imsc_text_from_cues(&parse_srt(input)?, language)
}
