//! WebVTT document parsing.
//!
//! Cite: W3C WebVTT: The Web Video Text Tracks Format
//! (<https://www.w3.org/TR/webvtt1/>) SS4 (file structure) / SS4.3.1 (cue
//! timings) / SS6.4 (payload escaping).
//!
//! Writing (`WEBVTT` signature, cue blocks, `X-TIMESTAMP-MAP` HLS segments)
//! is [`crate::writer`] (issue #568/#666). This module is the other half:
//! parsing a WebVTT document back into [`Cue`]s (needed for the
//! WebVTT -> SRT direction), [`parse_webvtt`].
//!
//! The parser is intentionally a **subset** reader: it extracts cue timing
//! and plain payload text, which is everything a lossless-for-SRT-purposes
//! reader needs. It recognises but drops (setting
//! [`ParsedWebVtt::lossy`]) constructs SRT cannot represent:
//!
//! - `NOTE` / `STYLE` / `REGION` blocks (SS4-SS6): dropped entirely.
//! - A cue identifier line (the optional line before the timing line):
//!   dropped -- SRT's leading integer is a strict *sequence* number, not
//!   carried from an arbitrary WebVTT identifier.
//! - Cue settings (`line:`/`position:`/`align:`/... after the end timestamp
//!   on the timing line): dropped.
//! - Inline markup (`<i>`/`<b>`/`<c...>`/timestamp tags/...) in the payload:
//!   **not** dropped -- passed through verbatim, since many real SRT
//!   consumers tolerate basic tags -- but flagged `lossy` because it is not
//!   part of the (nonexistent) SRT specification.

use crate::cue::Cue;
use crate::error::{Error, WebVttError};
use crate::text::{
    normalize_line_endings, parse_timestamp as parse_cue_timestamp, unescape_payload,
};
use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// Index of the timing line when a cue identifier line precedes it
/// (W3C WebVTT §4.3, cue timings).
const TIMING_LINE_AFTER_IDENTIFIER: usize = 2;

/// The result of [`parse_webvtt`]: the extracted cues, plus whether the
/// source document used any construct this crate's model (and SRT) cannot
/// represent.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct ParsedWebVtt {
    /// The extracted cues, in document order.
    pub cues: Vec<Cue>,
    /// `true` if the source document contained a `NOTE`/`STYLE`/`REGION`
    /// block, a cue identifier, cue settings, or inline markup -- anything
    /// this crate's plain `Cue` model (and SRT) cannot carry.
    pub lossy: bool,
}

/// Parse a WebVTT `(hh:)?mm:ss.ttt` timestamp, mapping the shared grammar's
/// error into this crate's [`Error::InvalidTimestamp`].
fn parse_timestamp(s: &str, sep: char) -> Result<u64, Error> {
    parse_cue_timestamp(s, sep)
        .map(|t| t.ticks_90khz())
        .map_err(|_| Error::InvalidTimestamp {
            timestamp: s.to_string(),
        })
}

/// Parse a WebVTT document (W3C WebVTT SS4) into [`ParsedWebVtt`].
///
/// # Errors
///
/// [`Error::InvalidWebVtt`] if the document does not open with the `WEBVTT`
/// signature, or a cue block's timing line is malformed;
/// [`Error::InvalidTimestamp`] if a timestamp does not match
/// `(hh:)?mm:ss.ttt`.
pub fn parse_webvtt(input: &str) -> Result<ParsedWebVtt, Error> {
    let input = input.strip_prefix('\u{FEFF}').unwrap_or(input); // optional BOM
    // Normalise to LF-only *before* splitting into lines: W3C WebVTT SS4
    // defines a line terminator as LF, lone CR, or CRLF (not just the LF/
    // CRLF pair `str::lines()` recognises) -- see `normalize_line_endings`'s
    // docs for why skipping this step lets a stray `\r` end up embedded in a
    // cue's text and then silently vanish on the next write.
    let normalized = normalize_line_endings(input);
    let mut lines = normalized.lines().peekable();
    let header = lines.next().ok_or(Error::EmptyInput)?;
    if !(header == "WEBVTT" || header.starts_with("WEBVTT ") || header.starts_with("WEBVTT\t")) {
        return Err(Error::InvalidWebVtt(WebVttError::MissingSignature));
    }

    // An `X-TIMESTAMP-MAP` header line (RFC 8216 SS3.5) immediately follows
    // the `WEBVTT` signature in HLS-segmented WebVTT (see
    // `crate::write_segment`, which emits exactly this).
    // It's document metadata, not a cue identifier -- skip it here so the
    // block grouper below never sees it and misreads it as an identifier
    // line with no timing line after it (issue #974).
    while lines
        .peek()
        .is_some_and(|line| line.starts_with("X-TIMESTAMP-MAP"))
    {
        lines.next();
    }

    // W3C WebVTT SS4.1: the file's optional header text is every line
    // directly following the signature line up to the first blank line
    // (e.g. a `Kind:`/`Language:` hint some encoders emit, or any other
    // free-form header text). This crate's `Cue` model cannot carry it, so
    // skip whatever is left of the header block here (flagging `lossy`)
    // instead of letting it fall into the cue-block grouper below, where a
    // header line that isn't `X-TIMESTAMP-MAP` and doesn't start a
    // NOTE/STYLE/REGION block was previously misread as a cue identifier
    // with no timing line after it and failed the *whole* document (issue
    // #1109, reopens #974).
    let mut header_lossy = false;
    while lines.peek().is_some_and(|line| !line.is_empty()) {
        lines.next();
        header_lossy = true;
    }

    // Group the remaining lines into blank-line-delimited blocks. This
    // walks `lines()` directly (rather than rejoining collected lines and
    // re-splitting on `"\n\n"`) so a block's position -- first, last, or
    // preceded/followed by any number of blank lines -- never changes how
    // it is delimited.
    let mut cues = Vec::new();
    let mut lossy = header_lossy;
    let mut current: Vec<&str> = Vec::new();

    let mut flush = |current: &mut Vec<&str>| -> Result<(), Error> {
        if current.is_empty() {
            return Ok(());
        }
        if let Some((cue, block_lossy)) = parse_block(current)? {
            cues.push(cue);
            lossy |= block_lossy;
        } else {
            lossy = true; // a dropped NOTE/STYLE/REGION block
        }
        current.clear();
        Ok(())
    };

    for line in lines {
        // W3C WebVTT SS4's block-boundary rule is "the line is the empty
        // string" -- a zero-length line -- NOT "the line is blank/
        // whitespace-only". A payload can legitimately have a
        // whitespace-only *interior* line (e.g. a single-space spacer line);
        // treating it as a block delimiter (via `.trim().is_empty()`) used
        // to silently truncate the cue right there, losing every line after
        // it (found by fuzzing the webvtt<->srt round-trip).
        if line.is_empty() {
            flush(&mut current)?;
        } else {
            current.push(line);
        }
    }
    flush(&mut current)?;

    Ok(ParsedWebVtt { cues, lossy })
}

/// A WebVTT block whose header is `NOTE`, `STYLE` or `REGION` (possibly
/// followed by a space and more text) is a non-cue block and is dropped.
fn is_non_cue_block(first: &str) -> bool {
    first == "NOTE"
        || first.starts_with("NOTE ")
        || first.starts_with("NOTE\t")
        || first == "STYLE"
        || first.starts_with("STYLE ")
        || first == "REGION"
        || first.starts_with("REGION ")
}

/// Parse one blank-line-delimited block's lines. Returns `Ok(None)` for a
/// block this crate deliberately drops (`NOTE`/`STYLE`/`REGION`); otherwise
/// `Ok(Some((cue, block_was_lossy)))`.
fn parse_block(lines: &[&str]) -> Result<Option<(Cue, bool)>, Error> {
    let mut lossy = false;
    let first = lines[0];

    if is_non_cue_block(first) {
        return Ok(None);
    }

    let (idx, timing_line) = if first.contains("-->") {
        (1, first)
    } else {
        // An identifier line precedes the timing line.
        lossy = true;
        let t = *lines
            .get(1)
            .ok_or(Error::InvalidWebVtt(WebVttError::IdentifierWithoutTiming))?;
        (TIMING_LINE_AFTER_IDENTIFIER, t)
    };

    let (start_str, after_arrow) = timing_line.split_once("-->").ok_or_else(|| {
        Error::InvalidWebVtt(WebVttError::MalformedTiming {
            line: format_timing(timing_line),
        })
    })?;
    let after_arrow = after_arrow.trim_start();
    let (end_str, settings) = match after_arrow.split_once(char::is_whitespace) {
        Some((e, s)) if !s.trim().is_empty() => (e, Some(s)),
        _ => (after_arrow.trim_end(), None),
    };
    if settings.is_some() {
        lossy = true;
    }

    let start = parse_timestamp(start_str.trim(), '.')?;
    let end = parse_timestamp(end_str.trim(), '.')?;
    // W3C WebVTT §4.3.1: a cue's end time must not precede its start time.
    if end < start {
        return Err(Error::InvalidWebVtt(WebVttError::EndBeforeStart));
    }

    let text_lines = &lines[idx..];
    if text_lines.iter().any(|l| l.contains('<')) {
        lossy = true;
    }
    let text = text_lines
        .iter()
        .map(|l| unescape_payload(l))
        .collect::<Vec<_>>()
        .join("\n");

    Ok(Some((
        Cue {
            start: timed_metadata::MediaTime::from_90khz_ticks(start),
            end: timed_metadata::MediaTime::from_90khz_ticks(end),
            text,
        },
        lossy,
    )))
}

fn format_timing(timing_line: &str) -> String {
    alloc::format!("cue block has no '-->' in its timing line: {timing_line:?}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{escape_payload, write_document, write_segment};

    /// CV-O2 (#1109): a cue whose end precedes its start is rejected.
    #[test]
    fn rejects_end_before_start() {
        let bad = "WEBVTT\n\n00:02.000 --> 00:01.000\nhi\n";
        assert!(matches!(parse_webvtt(bad), Err(Error::InvalidWebVtt(_))));
        let ok = "WEBVTT\n\n00:01.000 --> 00:01.000\nhi\n";
        assert!(parse_webvtt(ok).is_ok());
    }

    #[test]
    fn rejects_missing_signature() {
        let err = parse_webvtt("NOT WEBVTT\n\n").unwrap_err();
        assert!(matches!(err, Error::InvalidWebVtt(_)));
    }

    #[test]
    fn parses_plain_document() {
        let doc = "WEBVTT\n\n00:00:00.000 --> 00:00:02.000\nHello CMAF\n\n00:00:02.000 --> 00:00:04.000\nsecond cue\n";
        let parsed = parse_webvtt(doc).unwrap();
        assert!(!parsed.lossy);
        assert_eq!(parsed.cues.len(), 2);
        assert_eq!(parsed.cues[0].text, "Hello CMAF");
        assert_eq!(parsed.cues[1].text, "second cue");
    }

    #[test]
    fn identifier_line_is_lossy() {
        let doc = "WEBVTT\n\ncue-1\n00:00:00.000 --> 00:00:01.000\nhi\n";
        let parsed = parse_webvtt(doc).unwrap();
        assert!(parsed.lossy);
        assert_eq!(parsed.cues[0].text, "hi");
    }

    #[test]
    fn cue_settings_are_lossy() {
        let doc = "WEBVTT\n\n00:00:00.000 --> 00:00:01.000 line:0 align:start\nhi\n";
        let parsed = parse_webvtt(doc).unwrap();
        assert!(parsed.lossy);
        assert_eq!(parsed.cues[0].text, "hi");
    }

    #[test]
    fn inline_markup_is_lossy_but_kept() {
        let doc = "WEBVTT\n\n00:00:00.000 --> 00:00:01.000\n<i>hi</i>\n";
        let parsed = parse_webvtt(doc).unwrap();
        assert!(parsed.lossy);
        assert_eq!(parsed.cues[0].text, "<i>hi</i>");
    }

    #[test]
    fn note_style_region_blocks_are_dropped() {
        let doc = "WEBVTT\n\nNOTE this is a comment\n\nSTYLE\n::cue { color: red; }\n\n00:00:00.000 --> 00:00:01.000\nhi\n";
        let parsed = parse_webvtt(doc).unwrap();
        assert!(parsed.lossy);
        assert_eq!(parsed.cues.len(), 1);
        assert_eq!(parsed.cues[0].text, "hi");
    }

    #[test]
    fn unescape_is_inverse_of_escape() {
        let text = "a &lt; b &amp; c &gt; d";
        assert_eq!(unescape_payload(text), "a < b & c > d");
        assert_eq!(
            unescape_payload(&escape_payload("a < b & c > d")),
            "a < b & c > d"
        );
    }

    #[test]
    fn parse_tolerates_lone_cr_line_ending() {
        // W3C WebVTT SS4 defines a line terminator as LF, a lone CR (not
        // followed by LF), or CRLF -- `str::lines()` alone only recognises
        // the first and third forms. Found by fuzzing: without normalising
        // the second form too, a lone CR (or the CR of a malformed doubled
        // `\r\r\n`) survived as a literal control character embedded in a
        // cue's text, and then silently vanished on the next
        // `write_document` -> `parse_webvtt` round-trip.
        let doc = "WEBVTT\r\r00:00:00.000 --> 00:00:01.000\rhi\r";
        let parsed = parse_webvtt(doc).unwrap();
        assert_eq!(parsed.cues.len(), 1);
        assert_eq!(parsed.cues[0].text, "hi");

        let rewritten = write_document(&parsed.cues);
        let reparsed = parse_webvtt(&rewritten).unwrap();
        assert_eq!(reparsed.cues, parsed.cues);
    }

    #[test]
    fn whitespace_only_interior_line_is_not_a_block_delimiter() {
        // W3C WebVTT SS4's block boundary is a truly *empty* line (zero
        // characters), not any whitespace-only line. Found by fuzzing: a
        // single-space interior payload line used to be misread as the
        // blank line ending the cue, silently dropping every line after it.
        let doc = "WEBVTT\n\n00:00:00.000 --> 00:00:01.000\nhi\n \n\n";
        let parsed = parse_webvtt(doc).unwrap();
        assert_eq!(parsed.cues.len(), 1);
        assert_eq!(parsed.cues[0].text, "hi\n ");
    }

    #[test]
    fn parse_webvtt_accepts_write_segment_output() {
        // Issue #974: `write_segment` (HLS-segmented WebVTT, RFC 8216 SS3.5)
        // emits an `X-TIMESTAMP-MAP` header line right after `WEBVTT`.
        // `parse_webvtt` used to misread it as a cue-identifier line and
        // fail because no timing line followed it.
        let cues = alloc::vec![Cue {
            start: timed_metadata::MediaTime::from_90khz_ticks(9_090_000),
            end: timed_metadata::MediaTime::from_90khz_ticks(9_180_000),
            text: "hi".to_string(),
        }];
        let segment = write_segment(
            &cues,
            timed_metadata::MediaTime::from_90khz_ticks(9_000_000),
        );
        let parsed = parse_webvtt(&segment).unwrap();
        assert!(!parsed.lossy);
        assert_eq!(parsed.cues.len(), 1);
        assert_eq!(parsed.cues[0].text, "hi");
        // cue-local time = 90_000 ticks = 1.000s .. 2.000s (segment-relative,
        // NOT the original absolute times -- write_segment rebases them).
        assert_eq!(
            parsed.cues[0].start,
            timed_metadata::MediaTime::from_90khz_ticks(90_000)
        );
        assert_eq!(
            parsed.cues[0].end,
            timed_metadata::MediaTime::from_90khz_ticks(180_000)
        );
    }

    #[test]
    fn multiline_payload_round_trips_through_write_and_parse() {
        let cues = alloc::vec![Cue {
            start: timed_metadata::MediaTime::from_90khz_ticks(90_000),
            end: timed_metadata::MediaTime::from_90khz_ticks(180_000),
            text: "line one\nline two".to_string(),
        }];
        let doc = write_document(&cues);
        let parsed = parse_webvtt(&doc).unwrap();
        assert!(!parsed.lossy);
        assert_eq!(parsed.cues, cues);
    }

    #[test]
    fn a_cue_identifier_starting_with_note_is_not_a_note_block() {
        let doc = "WEBVTT\n\nNOTES1\n00:00:01.000 --> 00:00:02.000\nhello\n";
        let parsed = parse_webvtt(doc).unwrap();
        assert_eq!(parsed.cues.len(), 1);
        assert_eq!(parsed.cues[0].text, "hello");
    }

    #[test]
    fn note_followed_by_space_or_tab_or_alone_is_still_a_note_block() {
        for head in ["NOTE", "NOTE text", "NOTE\ttext"] {
            let doc = alloc::format!("WEBVTT\n\n{head}\n\n00:00:01.000 --> 00:00:02.000\nhello\n");
            assert_eq!(parse_webvtt(&doc).unwrap().cues.len(), 1, "{head:?}");
        }
    }

    #[test]
    fn trailing_whitespace_after_the_timing_line_is_not_settings() {
        let doc = "WEBVTT\n\n00:01.000 --> 00:02.000   \nhi\n";
        let parsed = parse_webvtt(doc).unwrap();
        assert!(!parsed.lossy);
        assert_eq!(parsed.cues.len(), 1);
        assert_eq!(parsed.cues[0].text, "hi");
        assert_eq!(
            parsed.cues[0].start,
            timed_metadata::MediaTime::from_90khz_ticks(90_000)
        );
        assert_eq!(
            parsed.cues[0].end,
            timed_metadata::MediaTime::from_90khz_ticks(180_000)
        );
    }

    #[test]
    fn malformed_timing_error_names_the_offending_line() {
        let err = parse_webvtt("WEBVTT\n\ncue-1\ngarbage\nhi\n").unwrap_err();
        assert_eq!(
            err,
            Error::InvalidWebVtt(WebVttError::MalformedTiming {
                line: "cue block has no '-->' in its timing line: \"garbage\"".to_string(),
            })
        );
    }
}
