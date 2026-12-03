#![doc = include_str!("../README.md")]
#![no_std]
#![warn(missing_docs)]
#![cfg_attr(docsrs, feature(doc_cfg))]

extern crate alloc;

/// The finishing methods every converter shares (`finalize`, `cues`,
/// `into_cues`, `into_webvtt`, `into_srt`), expanded inside an `impl` whose
/// struct holds the cue extractor in a field named `extractor`. One copy, so
/// the CEA-608, CEA-708 and Teletext converters cannot drift apart.
#[cfg(any(feature = "cc-data", feature = "teletext"))]
macro_rules! converter_tail {
    () => {
        /// Close any still-open cue at end of stream, at `end_pts_90k`.
        pub fn finalize(&mut self, end_pts_90k: u64) {
            self.extractor.finalize(end_pts_90k);
        }

        /// Remove and return every cue whose end is already known. A live
        /// session drains this after every frame so only the open cue is held.
        pub fn take_closed_cues(&mut self) -> alloc::vec::Vec<crate::Cue> {
            self.extractor.take_closed_cues()
        }

        /// The cue currently on screen, if any, without removing it.
        #[must_use]
        pub fn open_cue(&self) -> Option<crate::OpenCue> {
            self.extractor.open_cue()
        }

        /// The cues extracted so far, excluding any already taken.
        #[must_use]
        pub fn cues(&self) -> &[crate::Cue] {
            self.extractor.cues()
        }

        /// Consume the converter, returning the extracted cues.
        #[must_use]
        pub fn into_cues(self) -> alloc::vec::Vec<crate::Cue> {
            self.extractor.into_cues()
        }

        /// Consume the converter, rendering a standalone WebVTT document and
        /// the report of what it left out: cues that never had a duration,
        /// timeline breaks, styling, unmappable characters and, for every
        /// cue, the position the source gave it.
        #[must_use]
        pub fn into_webvtt(mut self) -> crate::Converted {
            let report = self.extractor.take_report();
            crate::report::converted(report, &self.extractor.into_cues(), crate::write_document)
        }

        /// Consume the converter, rendering an IMSC 1.1 Text document in
        /// `language` (`xml:lang`; empty when unknown), with a region per
        /// distinct CEA-608 caption-grid placement. The report carries what
        /// extraction left out as well as what the writer did.
        ///
        /// # Errors
        ///
        /// As [`write_imsc_text`](crate::write_imsc_text).
        #[cfg(feature = "ttml")]
        pub fn into_imsc_text(mut self, language: &str) -> Result<crate::Converted, crate::Error> {
            let extraction = self.extractor.take_report();
            let mut out = crate::write_imsc_text(&self.extractor.into_placed_cues(), language)?;
            out.report.merge(extraction);
            Ok(out)
        }

        /// Consume the converter, rendering an SRT document and the report of
        /// what it left out, as [`into_webvtt`](Self::into_webvtt).
        #[must_use]
        pub fn into_srt(mut self) -> crate::Converted {
            let report = self.extractor.take_report();
            crate::report::converted(report, &self.extractor.into_cues(), crate::write_srt)
        }
    };
}

mod cue;
pub mod error;
pub mod matrix;
#[cfg(any(feature = "ttml", feature = "cc-data", feature = "teletext"))]
pub mod report;
mod srt;
mod text;
mod webvtt;
mod writer;

#[cfg(feature = "cc-data")]
#[cfg_attr(docsrs, doc(cfg(feature = "cc-data")))]
mod cc;
#[cfg(feature = "ttml")]
#[cfg_attr(docsrs, doc(cfg(feature = "ttml")))]
mod imsc;
#[cfg(feature = "teletext")]
#[cfg_attr(docsrs, doc(cfg(feature = "teletext")))]
mod teletext;
#[cfg(feature = "ttml")]
#[cfg_attr(docsrs, doc(cfg(feature = "ttml")))]
mod ttml;

pub use error::{Error, SrtError, WebVttError};
pub use matrix::{MATRIX, MatrixEntry, SourceFormat, Support, TargetFormat, check};
pub use srt::{format_srt_timestamp, parse_srt, write_srt};
pub use text::{
    TimestampError, escape_payload, format_timestamp_with, hms_ms, normalize_line_endings,
    parse_timestamp, payload_lines, unescape_payload,
};
/// The shared cue type (start/end 90 kHz [`timed_metadata::MediaTime`] plus
/// plain display text) every WebVTT/SRT/CEA/Teletext path in this crate
/// speaks.
pub use writer::{
    cue_block, format_timestamp, write_document, write_mapped_document, write_segment,
};

#[cfg(any(feature = "cc-data", feature = "teletext"))]
pub use cue::OpenCue;
#[cfg(feature = "teletext")]
#[cfg_attr(docsrs, doc(cfg(feature = "teletext")))]
pub use cue::TeletextCueExtractor;
#[cfg(feature = "cc-data")]
#[cfg_attr(docsrs, doc(cfg(feature = "cc-data")))]
pub use cue::{Cea608CueExtractor, Cea708CueExtractor};
pub use cue::{Cue, PlacedCue, Placement};
#[cfg(feature = "ttml")]
#[cfg_attr(docsrs, doc(cfg(feature = "ttml")))]
pub use imsc::{imsc_text_from_cues, imsc_text_from_srt, imsc_text_from_webvtt, write_imsc_text};
#[cfg(any(feature = "ttml", feature = "cc-data", feature = "teletext"))]
pub use report::{ConversionReport, Converted, Feature, ReportItem};
#[cfg(feature = "ttml")]
#[cfg_attr(docsrs, doc(cfg(feature = "ttml")))]
pub use ttml::{StyledCue, TtmlCues, TtmlLimits, parse_ttml, ttml_to_srt, ttml_to_webvtt};
pub use webvtt::{ParsedWebVtt, parse_webvtt};

#[cfg(feature = "cc-data")]
#[cfg_attr(docsrs, doc(cfg(feature = "cc-data")))]
pub use cc::{Cea608ToWebVtt, Cea708ToWebVtt};
#[cfg(feature = "teletext")]
#[cfg_attr(docsrs, doc(cfg(feature = "teletext")))]
pub use teletext::TeletextToWebVtt;

/// Convert a WebVTT document to SRT (issue #931: "near-trivial", both are
/// plain text-and-timing formats).
///
/// Returns the SRT text plus whether anything was dropped: `true` if the
/// source used a construct SRT cannot represent (a cue identifier, cue
/// settings, or a `NOTE`/`STYLE`/`REGION` block -- see [`parse_webvtt`]'s
/// docs for the full list). Plain cues (the common case) round-trip
/// losslessly and this is `false`.
///
/// # Errors
///
/// Propagates [`parse_webvtt`]'s errors: [`Error::InvalidWebVtt`] /
/// [`Error::InvalidTimestamp`].
pub fn webvtt_to_srt(input: &str) -> Result<(alloc::string::String, bool), Error> {
    let parsed = parse_webvtt(input)?;
    Ok((write_srt(&parsed.cues), parsed.lossy))
}

/// Convert an SRT document to WebVTT. Lossless: SRT has no construct
/// WebVTT cannot represent.
///
/// # Errors
///
/// Propagates [`parse_srt`]'s errors: [`Error::InvalidSrt`] /
/// [`Error::InvalidTimestamp`].
pub fn srt_to_webvtt(input: &str) -> Result<alloc::string::String, Error> {
    let cues = parse_srt(input)?;
    Ok(write_document(&cues))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn webvtt_to_srt_and_back_is_stable_for_plain_cues() {
        let vtt = "WEBVTT\n\n00:00:00.000 --> 00:00:02.000\nHello CMAF\n\n00:00:02.000 --> 00:00:04.000\nsecond cue\n";
        let (srt, lossy) = webvtt_to_srt(vtt).unwrap();
        assert!(!lossy);
        assert!(srt.starts_with("1\n"));
        let back = srt_to_webvtt(&srt).unwrap();
        let reparsed = parse_webvtt(&back).unwrap();
        assert!(!reparsed.lossy);
        assert_eq!(reparsed.cues.len(), 2);
        assert_eq!(reparsed.cues[0].text, "Hello CMAF");
        assert_eq!(reparsed.cues[1].text, "second cue");
    }

    #[test]
    fn webvtt_to_srt_flags_lossy_cue_settings() {
        let vtt = "WEBVTT\n\n00:00:00.000 --> 00:00:01.000 align:start\nhi\n";
        let (_, lossy) = webvtt_to_srt(vtt).unwrap();
        assert!(lossy);
    }
}
