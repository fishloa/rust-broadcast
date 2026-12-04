//! Caption and subtitle format conversion: CEA-608/708 closed captions,
//! EBU Teletext subtitle pages and TTML / IMSC 1.1 Text in; WebVTT, SRT and
//! IMSC 1.1 Text out; WebVTT and SRT both ways.
//!
//! The sources are ANSI/CTA-608-E and ANSI/CTA-708-E (decoded by `cc-data`),
//! ETSI EN 300 706 V1.2.1 Teletext carried as ETSI EN 301 775 §4.5 data
//! fields (decoded by `dvb-vbi`), and W3C TTML2 / IMSC 1.1 (read by
//! `ttml-subtitle`); the targets are W3C WebVTT, the de facto SubRip form and
//! IMSC 1.1 Text. This crate owns the cue side: the cue extractors that turn
//! a decoder's screen into timed cues (pop-on, roll-up and paint-on
//! boundaries), the WebVTT and SRT readers and writers, and the IMSC writer.
//! Cue times are 90 kHz [`timed_metadata::MediaTime`] values unrolled across
//! the 33-bit PTS wrap. `transmux` and packagers call it to publish caption
//! tracks.
//!
//! Every conversion that loses something says so: the converters return a
//! [`Converted`] whose [`ConversionReport`] lists each dropped feature, and
//! [`matrix::MATRIX`] states up front which pairs are lossy, unsupported (DVB
//! bitmap subtitles to text) or not implemented. The core is `no_std` +
//! `alloc`; the TTML paths need `std`.
//!
//! # Quickstart
//!
//! WebVTT to SRT and back, and asking the matrix before converting:
//!
//! ```rust
//! use caption_convert::{SourceFormat, TargetFormat, check, srt_to_webvtt, webvtt_to_srt};
//!
//! let (srt, lossy) =
//!     webvtt_to_srt("WEBVTT\n\n00:00:00.000 --> 00:00:02.000\nHello\n").unwrap();
//! assert!(!lossy);
//! assert!(srt.starts_with("1\n"));
//! assert!(srt_to_webvtt(&srt).unwrap().starts_with("WEBVTT"));
//!
//! assert!(check(SourceFormat::Cea608, TargetFormat::Srt).is_ok());
//! assert!(check(SourceFormat::DvbBitmapSubtitle, TargetFormat::WebVtt).is_err());
//! ```
//!
//! # How do I...
//!
//! - Turn CEA-608 `cc_data()` into WebVTT: [`Cea608ToWebVtt`],
//!   `examples/cc_to_webvtt.rs`.
//! - Turn CEA-708 (DTVCC) into SRT, draining finished cues while live:
//!   [`Cea708ToWebVtt`], [`Cea708ToWebVtt::take_closed_cues`],
//!   [`Cea708ToWebVtt::open_cue`], [`write_srt`], `examples/cea708_to_srt.rs`.
//! - Turn a Teletext subtitle page into WebVTT or SRT: [`TeletextToWebVtt`],
//!   [`TeletextToWebVtt::push_wire_fields`],
//!   `examples/teletext_to_webvtt.rs`.
//! - Turn TTML / IMSC into WebVTT or SRT under caller limits:
//!   [`ttml_to_webvtt`], [`ttml_to_srt`], [`TtmlLimits`],
//!   `examples/ttml_to_webvtt.rs`.
//! - Write IMSC 1.1 Text from CEA-608, with a region per caption-grid
//!   placement: [`Cea608ToWebVtt::into_imsc_text`],
//!   `examples/captions_to_imsc.rs`.
//! - Write IMSC 1.1 Text from WebVTT or SRT: [`imsc_text_from_webvtt`],
//!   [`imsc_text_from_srt`], `examples/captions_to_imsc.rs`.
//! - Read what a conversion did not carry: [`Converted`],
//!   [`ConversionReport`], [`ReportItem`], `examples/captions_to_imsc.rs`.
//! - Ask whether a source and target pair converts at all: [`check`],
//!   [`SourceFormat`], [`TargetFormat`], `examples/captions_to_imsc.rs`.
//! - Convert WebVTT to SRT and back: [`webvtt_to_srt`], [`srt_to_webvtt`],
//!   `examples/webvtt_to_srt.rs`.
//! - Parse WebVTT or SRT into cues: [`parse_webvtt`], [`parse_srt`],
//!   [`Cue`], no example yet.
//!
//! # Choosing limits
//!
//! No limit struct here has a `Default`. Each one offers
//! `for_profile(broadcast_core::Profile)`, a complete preset whose every
//! number is a documented constant, and a typed `with_*` setter per field:
//!
//! | Profile | Sized for |
//! |---|---|
//! | `Embedded` | one program, a few hundred MB of memory, 32-bit or wasm32, few elementary streams (values provisional until measured, #4766) |
//! | `Device` | single-service playback on a phone, tablet, TV or desktop, about 30 s of read-ahead |
//! | `Server` | a live origin or HLS server carrying several programs |
//! | `Headend` | a whole multiplex with full SI/EPG, up to 2048 PIDs |
//!
//! The presets: [`ttml::TtmlLimits`]. A preset delivers a damaged unit flagged; dropping it
//! is the caller's opt-in.
//!
//! # Modules
//!
//! The converters, cue types, readers and writers live at the crate root.
//!
//! - [`matrix`]: the conversion matrix ([`MATRIX`], [`check`]).
//! - [`report`]: what a conversion dropped ([`ConversionReport`],
//!   [`Feature`]).
//! - [`error`]: [`Error`] and the WebVTT and SRT parse errors.
//!
//! # Feature flags
//!
//! - `std` (default): pass `std` through to the dependencies; the crate's
//!   own logic needs only `alloc`.
//! - `cc-data` (default): [`Cea608ToWebVtt`], [`Cea708ToWebVtt`] and their
//!   cue extractors, over `cc-data`'s decoders.
//! - `teletext` (default): [`TeletextToWebVtt`], over `dvb-vbi`'s page
//!   decode.
//! - `ttml` (default, implies `std`): TTML / IMSC 1.1 Text as a source and
//!   as a target, over `ttml-subtitle`.
//! - `serde`: serde on the dependency types.
//!
//! # Spec citations
//!
//! ANSI/CTA-608-E and ANSI/CTA-708-E as cited by `cc-data`; ETSI EN 300 706
//! V1.2.1 and ETSI EN 301 775 V1.2.1 §4.5; W3C WebVTT
//! (`private/specs-verified/rules/webvtt-rules.md`); W3C TTML2 and IMSC 1.1
//! as cited by `ttml-subtitle`. The conversion matrix and each lossy path
//! are documented in the crate README.
#![no_std]
#![deny(missing_docs)]
#![cfg_attr(docsrs, feature(doc_cfg))]

extern crate alloc;

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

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
