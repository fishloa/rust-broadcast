//! HLS playlist validator (RFC 8216bis draft-pantos-hls-rfc8216bis-22).
//!
//! Accepts a playlist text and a [`Report`](crate::Report), appending findings
//! for spec violations. Reuses [`broadcast_hls::MediaPlaylist::parse`] and
//! [`broadcast_hls::MasterPlaylist::parse`] as the structured parse layer — no
//! regex-based or line-by-line re-parsing of recognised tags.
//!
//! # Detection strategy
//!
//! 1. Attempt `MediaPlaylist::parse` first (the common case). If it succeeds,
//!    validate rule invariants the parser itself doesn't enforce (e.g. part
//!    duration limits, cross-reference integrity).
//! 2. If media parse fails, attempt `MasterPlaylist::parse` and apply
//!    multivariant rules.
//! 3. If both fail, the playlist kind comes from
//!    [`broadcast_hls::PlaylistSignature`] and the `#EXTM3U`,
//!    `#EXT-X-TARGETDURATION` and `#EXTINF` rules still apply, read through
//!    [`broadcast_hls::PlaylistLines`] — a parse failure *is* a finding.
//!
//! After the structured parse, also run a minimal set of line-based checks
//! on the original text for rules the structured model doesn't enforce:
//! DATERANGE well-formedness (via `broadcast_hls::DateRange::parse_tag_line`).
//!
//! # Rule IDs
//!
//! | ID | Severity | Description | Clause |
//! |---|---|---|---|
//! | `hls-parse-error` | Error | Playlist fails to parse as valid HLS | §4 |
//! | `hls-missing-extm3u` | Error | First non-empty line is not `#EXTM3U` | §4.4.1.1 |
//! | `hls-missing-targetduration` | Error | Media playlist with segments lacks TARGETDURATION | §4.4.3.1 |
//! | `hls-extinf-exceeds-target` | Error | EXTINF duration exceeds TARGETDURATION | §4.4.3.1 |
//! | `hls-part-duration-range` | Error | Part duration above PART-TARGET, or below 85% of it (exemptions apply to the lower bound only) | §4.4.4.9 |
//! | `hls-preload-hint-with-endlist` | Error | PRELOAD-HINT in a playlist with ENDLIST | §4.4.5.3 |
//! | `hls-skip-without-can-skip-until` | Error | EXT-X-SKIP without CAN-SKIP-UNTIL in SERVER-CONTROL | §4.4.5.2, §4.4.3.8 |
//! | `hls-malformed-daterange` | Error | DATERANGE line fails `DateRange::parse_tag_line` | §4.4.5.1 |
//! | `hls-program-date-time-invalid` | Warning | EXT-X-PROGRAM-DATE-TIME is not an ISO 8601 date-time (a bare date is not one): the parser drops the tag and the segment has no program date time | RFC 8216 §4.3.2.6 |
//! | `hls-media-*` | Error / Warning | EXT-X-MEDIA attribute and rendition-group rules; the `hls-media-*` rules are emitted from `broadcast_hls::MasterValidation` | §4.4.6.1, §4.4.6.1.1, §4.4.6.2, Apple authoring items 4.4–4.7, 5.11, 8.9–8.10 |

use crate::report::{Finding, Location, Report, Severity};
use broadcast_hls::PlaylistSignature;

/// Rounding term for a seconds value that must land on a whole number.
const ROUND_TO_NEAREST: f64 = 0.5;

/// Validate an HLS playlist text, appending findings for each violation.
///
/// `limits` are the caller's parse bounds; a playlist past one is reported as
/// unparseable, so a caller that must validate anything it accepted passes
/// bounds at least as large as its own input cap.
///
/// Line numbers in [`Location`] are 1-based; the stream is
/// [`StreamLocator::Unknown`](crate::StreamLocator::Unknown).
pub fn check_hls_playlist(text: &str, report: &mut Report, limits: &broadcast_hls::limits::Limits) {
    // Always run line-based DATERANGE checks on the original text — the
    // structured parser stores DATERANGE lines verbatim in `extra_tags`
    // without validating their internal attribute structure.
    check_daterange_lines(text, report);

    // Classify first: a Multivariant Playlist is identified by carrying an
    // `#EXT-X-STREAM-INF` or `#EXT-X-I-FRAME-STREAM-INF` tag (RFC 8216bis
    // §4.4.6.1/§4.4.6.5), and a Media Playlist by carrying `#EXTINF` or
    // `#EXT-X-TARGETDURATION`. Trying Media-then-Master by parse outcome
    // instead sent a *Media* Playlist that merely failed its media parse
    // (e.g. no segments and a missing TARGETDURATION) into the
    // multivariant branch, where `validate_master_playlist` had no rules and
    // reported clean (audit MD-W11).
    let signature = PlaylistSignature::of(text);
    let media_attempt = broadcast_hls::MediaPlaylist::parse(text, limits);
    let master_attempt = broadcast_hls::MasterPlaylist::parse(text, limits);

    match signature {
        PlaylistSignature::Media | PlaylistSignature::Both => {
            match media_attempt {
                Ok(media) => {
                    validate_media_playlist(&media, report);
                    check_declared_lines(text, report);
                }
                Err(err) => {
                    // The playlist *is* a Media Playlist (media-only tags are
                    // present) but does not parse. Report the parse error with its
                    // own location and reason — "failed to parse" with no line
                    // number is exactly the case a validator exists for.
                    report_parse_error(&err, "Media", report);
                    check_declared_lines(text, report);
                }
            }
        }
        PlaylistSignature::Multivariant => {
            match broadcast_hls::MasterValidation::parse(text, limits) {
                Ok(validation) => {
                    validate_master_playlist(&validation, report);
                    if let Err(err) = &master_attempt {
                        report_parse_error(err, "Multivariant", report);
                    }
                }
                Err(err) => report_parse_error(&err, "Multivariant", report),
            }
        }
        // Neither kind's signature tags are present. If one of the parses
        // nonetheless succeeds, trust it (the tags may be spelled in a way
        // the classifier does not look for); otherwise report whichever
        // error carries more information.
        _ => match (media_attempt, master_attempt) {
            (Ok(media), _) => {
                validate_media_playlist(&media, report);
                check_declared_lines(text, report);
            }
            // A playlist carrying neither a Media nor a Multivariant
            // signature tag is not a Playlist either parser can vouch for,
            // even when one of them happens to accept it. Reporting it clean
            // is the vacuous answer this classification exists to avoid: a
            // Media Playlist with neither `#EXTINF` nor
            // `#EXT-X-TARGETDURATION` (only `#EXT-X-ENDLIST`, say) lands
            // here (audit MD-W11).
            (_, Ok(_)) => {
                report.push(Finding::new(
                    Severity::Error,
                    Location::new(1),
                    "hls-unsupported-playlist",
                    "Playlist carries neither a Media Playlist tag (§4.4.3.1 EXT-X-TARGETDURATION, §4.4.4.1 EXTINF) nor a Multivariant Playlist tag (§4.4.6.1 EXT-X-STREAM-INF, §4.4.6.5 EXT-X-I-FRAME-STREAM-INF) — it cannot be validated as either",
                ));
            }
            (Err(media_err), Err(_)) => {
                report_parse_error(&media_err, "Media or Multivariant", report);
                check_declared_lines(text, report);
            }
        },
    }
}

/// Emit an `hls-parse-error` carrying the parser's own line number and reason.
fn report_parse_error(err: &broadcast_hls::Error, kind: &str, report: &mut Report) {
    // The parser's error carries the offending line number and the line
    // itself (RFC 8216bis §4.2); a validator that reports "failed to parse"
    // with no location is exactly the useless case (audit MD-W11).
    let line = match err {
        broadcast_hls::Error::HlsParse { line_no, .. } => *line_no,
        _ => 1,
    };
    report.push(Finding::new(
        Severity::Error,
        Location::new(line),
        "hls-parse-error",
        alloc::format!("Playlist failed to parse as a valid {kind} Playlist: {err}"),
    ));
}

// ---------------------------------------------------------------------------
// Media Playlist structured validation (RFC 8216bis)
// ---------------------------------------------------------------------------

fn validate_media_playlist(pl: &broadcast_hls::MediaPlaylist, report: &mut Report) {
    // The parser tolerated these (dropped the tag, kept the playlist): report each with its line.
    for diagnostic in &pl.diagnostics {
        let (rule, message) = match diagnostic.kind {
            broadcast_hls::ParseDiagnosticKind::InvalidProgramDateTime => (
                "hls-program-date-time-invalid",
                alloc::format!(
                    "{:?} is not an ISO 8601 date-time (RFC 8216 §4.3.2.6); the tag was dropped and its segment has no program date time",
                    diagnostic.line
                ),
            ),
            _ => continue,
        };
        report.push(Finding::new(
            Severity::Warning,
            Location::new(diagnostic.line_no),
            rule,
            message,
        ));
    }

    // hls-preload-hint-with-endlist — §4.4.5.3
    if pl.endlist
        && let Some(ref ll) = pl.low_latency
        && ll.preload_hint_part.is_some()
    {
        report.push(Finding::new(
            Severity::Error,
            Location::new(1),
            "hls-preload-hint-with-endlist",
            "Playlist carries EXT-X-ENDLIST and EXT-X-PRELOAD-HINT — §4.4.5.3: a playlist with ENDLIST MUST NOT contain PRELOAD-HINT",
        ));
    }

    // hls-skip-without-can-skip-until — §4.4.5.2, §4.4.3.8
    if pl.skip.is_some() {
        let has_can_skip = pl
            .low_latency
            .as_ref()
            .and_then(|ll| ll.can_skip_until)
            .is_some();
        if !has_can_skip {
            report.push(Finding::new(
                Severity::Error,
                Location::new(1),
                "hls-skip-without-can-skip-until",
                "EXT-X-SKIP present but EXT-X-SERVER-CONTROL has no CAN-SKIP-UNTIL — §4.4.3.8",
            ));
        }
    }

    // hls-part-duration-range — §4.4.4.9
    // "The duration of a Partial Segment MUST be less than or equal to the
    // Part Target Duration. The duration of each Partial Segment MUST be at
    // least 85% of the Part Target Duration, with the exception of Partial
    // Segments with the INDEPENDENT=YES or GAP=YES attribute, Partial Segments
    // that are immediately followed by a Partial Segment with a GAP=YES
    // attribute, and the final Partial Segment of any Parent Segment."
    //
    // The exemption list attaches to the 85% floor only — the upper bound is
    // checked for every part. The open (in-progress) segment's parts are
    // checked too: they are the live edge and the ones a client is about to
    // fetch.
    if let Some(ref ll) = pl.low_latency {
        let part_target = ll.part_target.map_or(0.0, |pt| pt.get());
        if part_target > 0.0 {
            let lower = part_target * HLS_PART_DURATION_MIN_FRACTION;
            let upper = part_target;

            // The "immediately followed by a GAP=YES part" exemption needs no
            // special handling across a Parent Segment boundary: the part
            // that ends a segment is *already* floor-exempt as "the final
            // Partial Segment of any Parent Segment" (§4.4.4.9), so whether
            // the next segment's first part is a GAP cannot change the
            // verdict for it. Within a segment the following part is checked
            // directly.
            for (seg_idx, seg) in pl.segments.iter().enumerate() {
                check_part_durations(&seg.parts, seg_idx + 1, lower, upper, report);
            }
            if let Some(ref open) = pl.open_segment {
                check_part_durations(&open.parts, pl.segments.len() + 1, lower, upper, report);
            }
        }
    }
}

/// Apply the §4.4.4.9 part-duration bounds to one parent segment's parts.
///
/// The upper bound (`<= PART-TARGET`) applies to **every** part; the
/// exemptions (INDEPENDENT, GAP, followed-by-GAP, final part of the parent
/// segment) relax only the 85% lower bound.
fn check_part_durations(
    parts: &[broadcast_hls::PartSpec],
    segment_number: usize,
    lower: f64,
    upper: f64,
    report: &mut Report,
) {
    let part_count = parts.len();
    for (part_idx, part) in parts.iter().enumerate() {
        let is_last_of_seg = part_idx == part_count.saturating_sub(1);
        let next_is_gap = parts.get(part_idx + 1).is_some_and(|p| p.gap);
        let lower_exempt = part.independent || part.gap || is_last_of_seg || next_is_gap;

        let duration = part.duration.get();
        // A tolerance for the exact-float comparison: the durations come from
        // decimal text with three fractional digits, so a mathematically
        // equal bound can land one ULP off. 1 ms is far below any real
        // violation and far above the representation error.
        let over_upper = duration > upper + PART_DURATION_EPSILON_S;
        let under_lower = !lower_exempt && duration < lower - PART_DURATION_EPSILON_S;
        if !over_upper && !under_lower {
            continue;
        }

        let bound = if over_upper {
            alloc::format!("must be <= {upper:.3} (PART-TARGET)")
        } else {
            alloc::format!("must be >= {lower:.3} (85% of PART-TARGET)")
        };
        let exempt_note = if over_upper && lower_exempt {
            " — the §4.4.4.9 exemptions relax only the 85% floor, not this upper bound"
        } else {
            ""
        };
        report.push(Finding::new(
            Severity::Error,
            Location::new(segment_number),
            "hls-part-duration-range",
            alloc::format!(
                "Partial segment {part_idx} of segment {segment_number} has duration {duration} \
                 — {bound} per §4.4.4.9{exempt_note}",
            ),
        ));
    }
}

// ---------------------------------------------------------------------------
// Master Playlist structured validation (RFC 8216bis)
// ---------------------------------------------------------------------------

fn validate_master_playlist(validation: &broadcast_hls::MasterValidation, report: &mut Report) {
    use broadcast_hls::MasterValidationDiagnostic as D;
    for diagnostic in &validation.diagnostics {
        let severity = match diagnostic {
            D::ForcedNotAutoselect { .. } | D::AutoselectNotDistinct { .. } => Severity::Warning,
            _ => Severity::Error,
        };
        report.push(Finding::new(
            severity,
            Location::new(diagnostic.line_no()),
            diagnostic.name(),
            diagnostic.message(),
        ));
    }
}

// ---------------------------------------------------------------------------
// DATERANGE line checks on original text (RFC 8216bis §4.4.5.1)
// ---------------------------------------------------------------------------

fn check_daterange_lines(text: &str, report: &mut Report) {
    for line in broadcast_hls::PlaylistLines::scan(text).daterange() {
        if line.parse().is_err() {
            report.push(Finding::new(
                Severity::Error,
                Location::new(line.line_no()),
                "hls-malformed-daterange",
                "Malformed #EXT-X-DATERANGE line — §4.4.5.1",
            ));
        }
    }
}

// ---------------------------------------------------------------------------
// Checks on the lines a playlist declares, whether or not it parsed
// ---------------------------------------------------------------------------

fn check_declared_lines(text: &str, report: &mut Report) {
    let lines = broadcast_hls::PlaylistLines::scan(text);

    // hls-missing-extm3u — §4.4.1.1
    if !lines.extm3u_first() {
        report.push(Finding::new(
            Severity::Error,
            Location::new(1),
            "hls-missing-extm3u",
            "First non-empty line must be exactly '#EXTM3U' — §4.4.1.1",
        ));
    }

    // hls-missing-targetduration — §4.4.3.1
    if !lines.extinf().is_empty() && !lines.target_duration_declared() {
        report.push(Finding::new(
            Severity::Error,
            Location::new(1),
            "hls-missing-targetduration",
            "Media playlist with EXTINF entries must include #EXT-X-TARGETDURATION — §4.4.3.1",
        ));
    }

    // hls-extinf-exceeds-target — §4.4.3.1
    if let Some(target_duration) = lines.target_duration() {
        for extinf in lines.extinf() {
            let Some(dur) = extinf.duration() else {
                continue;
            };
            let rounded = (dur + ROUND_TO_NEAREST) as u64;
            if rounded > target_duration {
                report.push(Finding::new(
                    Severity::Error,
                    Location::new(extinf.line_no()),
                    "hls-extinf-exceeds-target",
                    alloc::format!(
                        "EXTINF duration {dur} (rounded to {rounded}) exceeds TARGETDURATION {target_duration} — §4.4.3.1",
                    ),
                ));
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Constants
// ---------------------------------------------------------------------------

/// Minimum fraction of `PART-TARGET` a part duration must be (§4.4.4.9).
const HLS_PART_DURATION_MIN_FRACTION: f64 = 0.85;

/// Tolerance for the part-duration bound comparisons, in seconds — see
/// [`check_part_durations`].
const PART_DURATION_EPSILON_S: f64 = 0.001;
