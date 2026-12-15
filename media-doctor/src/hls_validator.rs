//! HLS playlist validator (RFC 8216bis draft-pantos-hls-rfc8216bis-22).
//!
//! Accepts a playlist text and a [`Report`](crate::Report), appending findings
//! for spec violations. Reuses [`broadcast_hls::MediaPlaylist::parse`] and
//! [`broadcast_hls::MasterPlaylist::parse_tolerant`] as the structured
//! parse layer — no regex-based or line-by-line re-parsing of recognised
//! tags in media-doctor. Multivariant rules are evaluated from the typed
//! `TolerantMasterPlaylist` model plus its preserved source attributes.
//!
//! # Detection strategy
//!
//! 1. Attempt `MediaPlaylist::parse` first (the common case). If it succeeds,
//!    validate rule invariants the parser itself doesn't enforce (e.g. part
//!    duration limits, cross-reference integrity).
//! 2. If the playlist is a Multivariant Playlist, attempt a tolerant
//!    `MasterPlaylist::parse_tolerant`. Its typed model retains every
//!    rendition, variant and I-frame variant, so a media-doctor-owned rule
//!    table can emit one finding per violated rule without a strict parse
//!    failure hiding the rest. A strict parse failure is reported as
//!    `hls-parse-error` only when the tolerant read produced no specific
//!    rule finding, so one violation is never reported twice.
//! 3. If neither kind's signature tags are present, line-based checks still
//!    apply (`#EXTM3U`, `#EXT-X-TARGETDURATION`, `#EXTINF`) — a parse failure
//!    *is* a finding.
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
//! | `hls-media-missing-type` | Error | EXT-X-MEDIA has no TYPE | §4.4.6.1 |
//! | `hls-media-invalid-type` | Error | EXT-X-MEDIA has an unknown TYPE | §4.4.6.1 |
//! | `hls-media-missing-group-id` | Error | EXT-X-MEDIA has no GROUP-ID | §4.4.6.1 |
//! | `hls-media-missing-name` | Error | EXT-X-MEDIA has no NAME | §4.4.6.1 |
//! | `hls-media-duplicate-name` | Error | Two members of one (TYPE,GROUP-ID) group share NAME | §4.4.6.1.1 |
//! | `hls-media-duplicate-default` | Error | More than one DEFAULT=YES in a (TYPE,GROUP-ID) group | §4.4.6.1.1 |
//! | `hls-media-default-without-autoselect` | Error | DEFAULT=YES with explicit AUTOSELECT=NO | §4.4.6.1 |
//! | `hls-media-invalid-boolean` | Error | DEFAULT/AUTOSELECT/FORCED is neither YES nor NO | §4.4.6.1 |
//! | `hls-media-forced-on-non-subtitles` | Error | FORCED appears on a non-SUBTITLES rendition | §4.4.6.1 |
//! | `hls-media-bit-depth-on-non-audio` | Error | BIT-DEPTH appears on a non-AUDIO rendition | §4.4.6.1 |
//! | `hls-media-sample-rate-on-non-audio` | Error | SAMPLE-RATE appears on a non-AUDIO rendition | §4.4.6.1 |
//! | `hls-media-invalid-stable-rendition-id` | Error | STABLE-RENDITION-ID uses a character outside `[a-zA-Z0-9+/=._-]` | §4.4.6.1 |
//! | `hls-media-missing-instream-id` | Error | TYPE=CLOSED-CAPTIONS has no INSTREAM-ID | §4.4.6.1 |
//! | `hls-media-invalid-instream-id` | Error | CLOSED-CAPTIONS INSTREAM-ID is not CC1..CC4 or SERVICE1..63 | §4.4.6.1 |
//! | `hls-media-invalid-other-instream-id` | Error | INSTREAM-ID outside CLOSED-CAPTIONS uses a character outside `[A-Za-z0-9.]` | §4.4.6.1 |
//! //! | `hls-media-closed-captions-uri` | Error | URI appears on TYPE=CLOSED-CAPTIONS | §4.4.6.1 |
//! | `hls-media-invalid-language` | Error | LANGUAGE/ASSOC-LANGUAGE is not a BCP 47 language tag | §4.4.6.1 |
//! | `hls-media-missing-language` | Error | Apple authoring item 8.10: LANGUAGE missing on a non-VIDEO rendition | Apple 8.10 |
//! | `hls-media-accessibility-not-autoselect` | Error | Accessibility subtitles without AUTOSELECT=YES | Apple 4.6 |
//! | `hls-media-accessibility-characteristics` | Error | Partially marked deaf/hard-of-hearing subtitles | Apple 4.5 |
//! | `hls-media-forced-not-autoselect` | Warning | Forced subtitles without AUTOSELECT=YES | Apple 5.11 |
//! | `hls-media-dangling-group` | Error | Variant/I-frame variant names a group no EXT-X-MEDIA of matching TYPE declares | §4.4.6.2, §4.4.6.3 |
//! | `hls-media-cc-none-mixed` | Error | CLOSED-CAPTIONS=NONE used on some but not all variants | §4.4.6.2 |
//! | `hls-media-autoselect-not-distinct` | Warning | Two AUTOSELECT=YES members of one group have identical selection attributes | §4.4.6.1.1 |
//! | `hls-media-group-members-differ` | Error | Same-TYPE groups have different member sets, or corresponding members differ in attributes other than URI, CHANNELS, BIT-DEPTH, STABLE-RENDITION-ID, INSTREAM-ID and SAMPLE-RATE | §4.4.6.1.1 |
//!
//! A group is identified by `(TYPE, GROUP-ID)`. Reusing a GROUP-ID with a
//! different TYPE is a different group and is not itself a violation.

use crate::report::{Finding, Location, Report, Severity};
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::String;
use alloc::vec::Vec;
use broadcast_hls::{
    AttrValue, ClosedCaptionsRef, MasterPlaylist, MediaType, PlaylistSignature,
    TolerantMasterPlaylist,
};

/// Rounding term for a seconds value that must land on a whole number.
const ROUND_TO_NEAREST: f64 = 0.5;

const CC_CHANNEL_MIN: u8 = 1;
const CC_CHANNEL_MAX: u8 = 4;
const CC_CHANNEL_DIGITS: usize = 1;
const CC_SERVICE_MIN: u8 = 1;
const CC_SERVICE_MAX: u8 = 63;
const BCP47_PRIMARY_MIN_LEN: usize = 2;
const BCP47_SUBTAG_MAX_LEN: usize = 8;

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
    let master_attempt = MasterPlaylist::parse(text, limits);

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
            // The strict parse remains strict. Read the tolerant model once
            // and run media-doctor's own rule table over it, so one bad
            // rendition does not hide the other findings. A strict parse
            // failure is reported as `hls-parse-error` unless a specific
            // finding for the *same* construct was emitted.
            let findings_before = report.findings().len();
            match MasterPlaylist::parse_tolerant(text, limits) {
                Ok(master) => {
                    validate_master_playlist(&master, report);
                    if let Err(err) = &master_attempt
                        && !strict_failure_is_covered(err, &report.findings()[findings_before..])
                    {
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

/// A strict failure is covered only by a finding for the same construct.
///
/// A bad variant `BANDWIDTH`, `RESOLUTION` or `FRAME-RATE`, or an I-frame
/// variant without `URI`, has no rule in this table: an unrelated finding
/// must not hide the parse error. The `EXT-X-MEDIA` attribute rules do cover
/// the strict failures they name (the parser does not attach a source line
/// to every attribute-list error).
fn strict_failure_is_covered(err: &broadcast_hls::Error, findings: &[Finding]) -> bool {
    let message = alloc::format!("{err}");
    // The strict parser also prints the offending tag line, which can carry
    // unrelated attributes, so test the parser's own reason before scanning
    // the tag text. Ordered from the most specific reason to the most generic.
    let rules: &[&str] = if message.contains("URI MUST NOT be present when TYPE is CLOSED-CAPTIONS")
    {
        &["hls-media-closed-captions-uri"]
    } else if message.contains("missing required TYPE") {
        &["hls-media-missing-type"]
    } else if message.contains("invalid TYPE") {
        &["hls-media-invalid-type"]
    } else if message.contains("missing required GROUP-ID") {
        &["hls-media-missing-group-id"]
    } else if message.contains("missing required NAME") {
        &["hls-media-missing-name"]
    } else if message.contains("INSTREAM-ID") {
        &[
            "hls-media-missing-instream-id",
            "hls-media-invalid-instream-id",
            "hls-media-invalid-other-instream-id",
        ]
    } else if message.contains("STABLE-RENDITION-ID") {
        &["hls-media-invalid-stable-rendition-id"]
    } else if message.contains("BIT-DEPTH") {
        &["hls-media-bit-depth-on-non-audio"]
    } else if message.contains("SAMPLE-RATE") {
        &["hls-media-sample-rate-on-non-audio"]
    } else if message.contains("CHARACTERISTICS") {
        &["hls-media-accessibility-characteristics"]
    } else if message.contains("more than one DEFAULT=YES member") {
        &["hls-media-duplicate-default"]
    } else if message.contains("FORCED") {
        &[
            "hls-media-forced-on-non-subtitles",
            "hls-media-forced-not-autoselect",
        ]
    } else if message.contains("DEFAULT") || message.contains("AUTOSELECT") {
        &[
            "hls-media-invalid-boolean",
            "hls-media-default-without-autoselect",
            "hls-media-accessibility-not-autoselect",
            "hls-media-forced-not-autoselect",
        ]
    } else if message.contains("LANGUAGE") {
        &["hls-media-invalid-language", "hls-media-missing-language"]
    } else if message.contains("more than one member named") {
        &["hls-media-duplicate-name"]
    } else if message.contains("GROUP-ID") {
        &["hls-media-missing-group-id"]
    } else if message.contains("NAME") {
        &["hls-media-missing-name", "hls-media-duplicate-name"]
    } else if message.contains("TYPE") {
        &["hls-media-missing-type", "hls-media-invalid-type"]
    } else if message.contains("EXT-X-MEDIA") {
        &[
            "hls-media-missing-type",
            "hls-media-invalid-type",
            "hls-media-missing-group-id",
            "hls-media-missing-name",
            "hls-media-duplicate-name",
            "hls-media-duplicate-default",
            "hls-media-default-without-autoselect",
            "hls-media-invalid-boolean",
            "hls-media-invalid-stable-rendition-id",
            "hls-media-missing-instream-id",
            "hls-media-invalid-instream-id",
            "hls-media-invalid-other-instream-id",
            "hls-media-closed-captions-uri",
            "hls-media-invalid-language",
            "hls-media-missing-language",
            "hls-media-accessibility-not-autoselect",
            "hls-media-accessibility-characteristics",
            "hls-media-forced-not-autoselect",
        ]
    } else {
        // BANDWIDTH, RESOLUTION, FRAME-RATE, a missing I-frame URI, etc.
        // have no rule here; their strict failure must stay visible.
        return false;
    };
    findings.iter().any(|f| rules.contains(&f.rule_id.as_str()))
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

// ---------------------------------------------------------------------------
// Master Playlist rule table (RFC 8216bis §4.4.6.1/.1.1/.2/.3, Apple items)
// ---------------------------------------------------------------------------

/// One media-doctor-owned Multivariant rule: stable ID, severity, clause and
/// the producing check. Kept as data so the documented table above and the
/// emitted findings cannot drift apart silently.
#[derive(Clone, Copy)]
struct MasterRule {
    id: &'static str,
    severity: Severity,
    clause: &'static str,
}

const ACCESSIBILITY_DIALOG: &str = "public.accessibility.transcribes-spoken-dialog";
const ACCESSIBILITY_SOUND: &str = "public.accessibility.describes-music-and-sound";

const RULE_MEDIA_MISSING_TYPE: MasterRule = MasterRule {
    id: "hls-media-missing-type",
    severity: Severity::Error,
    clause: "§4.4.6.1",
};
const RULE_MEDIA_INVALID_TYPE: MasterRule = MasterRule {
    id: "hls-media-invalid-type",
    severity: Severity::Error,
    clause: "§4.4.6.1",
};
const RULE_MEDIA_MISSING_GROUP_ID: MasterRule = MasterRule {
    id: "hls-media-missing-group-id",
    severity: Severity::Error,
    clause: "§4.4.6.1",
};
const RULE_MEDIA_MISSING_NAME: MasterRule = MasterRule {
    id: "hls-media-missing-name",
    severity: Severity::Error,
    clause: "§4.4.6.1",
};
const RULE_MEDIA_DUPLICATE_NAME: MasterRule = MasterRule {
    id: "hls-media-duplicate-name",
    severity: Severity::Error,
    clause: "§4.4.6.1.1",
};
const RULE_MEDIA_DUPLICATE_DEFAULT: MasterRule = MasterRule {
    id: "hls-media-duplicate-default",
    severity: Severity::Error,
    clause: "§4.4.6.1.1",
};
const RULE_MEDIA_DEFAULT_WITHOUT_AUTOSELECT: MasterRule = MasterRule {
    id: "hls-media-default-without-autoselect",
    severity: Severity::Error,
    clause: "§4.4.6.1",
};
const RULE_MEDIA_INVALID_BOOLEAN: MasterRule = MasterRule {
    id: "hls-media-invalid-boolean",
    severity: Severity::Error,
    clause: "§4.4.6.1",
};
const RULE_MEDIA_FORCED_ON_NON_SUBTITLES: MasterRule = MasterRule {
    id: "hls-media-forced-on-non-subtitles",
    severity: Severity::Error,
    clause: "§4.4.6.1",
};
const RULE_MEDIA_BIT_DEPTH_ON_NON_AUDIO: MasterRule = MasterRule {
    id: "hls-media-bit-depth-on-non-audio",
    severity: Severity::Error,
    clause: "§4.4.6.1",
};
const RULE_MEDIA_SAMPLE_RATE_ON_NON_AUDIO: MasterRule = MasterRule {
    id: "hls-media-sample-rate-on-non-audio",
    severity: Severity::Error,
    clause: "§4.4.6.1",
};
const RULE_MEDIA_INVALID_STABLE_RENDITION_ID: MasterRule = MasterRule {
    id: "hls-media-invalid-stable-rendition-id",
    severity: Severity::Error,
    clause: "§4.4.6.1",
};
const RULE_MEDIA_MISSING_INSTREAM_ID: MasterRule = MasterRule {
    id: "hls-media-missing-instream-id",
    severity: Severity::Error,
    clause: "§4.4.6.1",
};
const RULE_MEDIA_INVALID_INSTREAM_ID: MasterRule = MasterRule {
    id: "hls-media-invalid-instream-id",
    severity: Severity::Error,
    clause: "§4.4.6.1",
};
const RULE_MEDIA_INVALID_OTHER_INSTREAM_ID: MasterRule = MasterRule {
    id: "hls-media-invalid-other-instream-id",
    severity: Severity::Error,
    clause: "§4.4.6.1",
};
const RULE_MEDIA_CLOSED_CAPTIONS_URI: MasterRule = MasterRule {
    id: "hls-media-closed-captions-uri",
    severity: Severity::Error,
    clause: "§4.4.6.1",
};
const RULE_MEDIA_INVALID_LANGUAGE: MasterRule = MasterRule {
    id: "hls-media-invalid-language",
    severity: Severity::Error,
    clause: "§4.4.6.1",
};
const RULE_MEDIA_MISSING_LANGUAGE: MasterRule = MasterRule {
    id: "hls-media-missing-language",
    severity: Severity::Error,
    clause: "Apple 8.10",
};
const RULE_MEDIA_ACCESSIBILITY_NOT_AUTOSELECT: MasterRule = MasterRule {
    id: "hls-media-accessibility-not-autoselect",
    severity: Severity::Error,
    clause: "Apple 4.6",
};
const RULE_MEDIA_ACCESSIBILITY_CHARACTERISTICS: MasterRule = MasterRule {
    id: "hls-media-accessibility-characteristics",
    severity: Severity::Error,
    clause: "Apple 4.5",
};
const RULE_MEDIA_FORCED_NOT_AUTOSELECT: MasterRule = MasterRule {
    id: "hls-media-forced-not-autoselect",
    severity: Severity::Warning,
    clause: "Apple 5.11",
};
const RULE_MEDIA_DANGLING_GROUP: MasterRule = MasterRule {
    id: "hls-media-dangling-group",
    severity: Severity::Error,
    clause: "§4.4.6.2, §4.4.6.3",
};
const RULE_MEDIA_CC_NONE_MIXED: MasterRule = MasterRule {
    id: "hls-media-cc-none-mixed",
    severity: Severity::Error,
    clause: "§4.4.6.2",
};
const RULE_MEDIA_AUTOSELECT_NOT_DISTINCT: MasterRule = MasterRule {
    id: "hls-media-autoselect-not-distinct",
    severity: Severity::Warning,
    clause: "§4.4.6.1.1",
};
const RULE_MEDIA_GROUP_MEMBERS_DIFFER: MasterRule = MasterRule {
    id: "hls-media-group-members-differ",
    severity: Severity::Error,
    clause: "§4.4.6.1.1",
};

/// The typed value of one attribute, plus whether it was explicitly present
/// in the preserved source attributes. The tolerant parser drops malformed values but keeps
/// the raw attribute, which lets the rules distinguish "absent" from
/// "present but invalid" without reading the original line.
struct Attr {
    raw: Option<(String, bool)>,
}

impl Attr {
    fn of(attrs: &[(String, AttrValue)], name: &str) -> Self {
        Self {
            raw: attrs
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, v)| (String::from(v.as_str()), v.is_quoted())),
        }
    }

    fn present(&self) -> bool {
        self.raw.is_some()
    }

    fn value(&self) -> Option<&str> {
        self.raw.as_ref().map(|(v, _)| v.as_str())
    }
}

/// A rendition view assembled from the typed model and its source attributes.
struct RenditionView<'a> {
    source_line: usize,
    rendition: &'a broadcast_hls::MediaRendition,
    attrs: &'a [(String, AttrValue)],
    media_type: Option<MediaType>,
    group_id: Option<&'a str>,
    name: Option<&'a str>,
}

fn view(pl: &TolerantMasterPlaylist) -> Vec<RenditionView<'_>> {
    pl.media
        .iter()
        .enumerate()
        .map(|(index, m)| {
            let source = pl.media_source(index).expect("one source per rendition");
            let attrs = source.attrs();
            RenditionView {
                source_line: source.line(),
                rendition: m,
                attrs,
                // The tolerant model reports an unknown/missing TYPE as the
                // Audio default; the raw attribute is authoritative.
                media_type: if attrs.iter().any(|(n, _)| n == "TYPE") {
                    media_type_from_attrs(attrs)
                } else {
                    None
                },
                group_id: (!m.group_id.is_empty()).then_some(m.group_id.as_str()),
                name: (!m.name.is_empty()).then_some(m.name.as_str()),
            }
        })
        .collect()
}

fn media_type_from_attrs(attrs: &[(String, AttrValue)]) -> Option<MediaType> {
    let raw = attrs.iter().find(|(n, _)| n == "TYPE")?.1.as_str();
    match raw {
        "AUDIO" => Some(MediaType::Audio),
        "VIDEO" => Some(MediaType::Video),
        "SUBTITLES" => Some(MediaType::Subtitles),
        "CLOSED-CAPTIONS" => Some(MediaType::ClosedCaptions),
        _ => None,
    }
}

fn push_rule(rule: MasterRule, line: usize, message: String, report: &mut Report) {
    report.push(Finding::new(
        rule.severity,
        Location::new(line),
        rule.id,
        alloc::format!("{message} — {}", rule.clause),
    ));
}

/// Apply every Multivariant rule. All findings come from typed fields and
/// `source_attrs`; no re-parsing of the playlist text happens here.
fn validate_master_playlist(pl: &TolerantMasterPlaylist, report: &mut Report) {
    let views = view(pl);

    for v in &views {
        check_rendition(v, report);
    }
    check_groups(&views, report);
    check_variants(pl, &views, report);
}

fn check_rendition(v: &RenditionView<'_>, report: &mut Report) {
    let m = v.rendition;
    let line = v.source_line;
    let a = |name: &str| Attr::of(v.attrs, name);

    let type_attr = a("TYPE");
    if !type_attr.present() {
        push_rule(
            RULE_MEDIA_MISSING_TYPE,
            line,
            "EXT-X-MEDIA must carry TYPE".into(),
            report,
        );
    } else if v.media_type.is_none() {
        push_rule(
            RULE_MEDIA_INVALID_TYPE,
            line,
            alloc::format!(
                "EXT-X-MEDIA TYPE={:?} is not AUDIO, VIDEO, SUBTITLES or CLOSED-CAPTIONS",
                type_attr.value().unwrap_or_default()
            ),
            report,
        );
    }

    if !a("GROUP-ID").present() {
        push_rule(
            RULE_MEDIA_MISSING_GROUP_ID,
            line,
            "EXT-X-MEDIA must carry GROUP-ID".into(),
            report,
        );
    }
    if !a("NAME").present() {
        push_rule(
            RULE_MEDIA_MISSING_NAME,
            line,
            "EXT-X-MEDIA must carry NAME".into(),
            report,
        );
    }

    // DEFAULT/AUTOSELECT/FORCED must be YES or NO when present. The typed
    // model maps anything else to `false`, so raw attrs decide validity.
    for name in ["DEFAULT", "AUTOSELECT", "FORCED"] {
        if let Some(value) = a(name).value()
            && value != "YES"
            && value != "NO"
        {
            push_rule(
                RULE_MEDIA_INVALID_BOOLEAN,
                line,
                alloc::format!("{name}={value:?} is neither YES nor NO"),
                report,
            );
        }
    }

    // Absent AUTOSELECT is NO; DEFAULT=YES never infers AUTOSELECT=YES.
    let default = a("DEFAULT");
    let autoselect = a("AUTOSELECT");
    let forced = a("FORCED");
    let auto_yes = autoselect.value() == Some("YES");
    if default.value() == Some("YES") && autoselect.value() == Some("NO") {
        push_rule(
            RULE_MEDIA_DEFAULT_WITHOUT_AUTOSELECT,
            line,
            "DEFAULT=YES with explicit AUTOSELECT=NO".into(),
            report,
        );
    }

    if forced.value() == Some("YES") && v.media_type != Some(MediaType::Subtitles) {
        push_rule(
            RULE_MEDIA_FORCED_ON_NON_SUBTITLES,
            line,
            "FORCED is only allowed on TYPE=SUBTITLES".into(),
            report,
        );
    }
    if v.media_type != Some(MediaType::Audio) {
        if let Some(value) = a("BIT-DEPTH").value() {
            push_rule(
                RULE_MEDIA_BIT_DEPTH_ON_NON_AUDIO,
                line,
                alloc::format!("BIT-DEPTH={value} is only allowed on TYPE=AUDIO"),
                report,
            );
        }
        if let Some(value) = a("SAMPLE-RATE").value() {
            push_rule(
                RULE_MEDIA_SAMPLE_RATE_ON_NON_AUDIO,
                line,
                alloc::format!("SAMPLE-RATE={value} is only allowed on TYPE=AUDIO"),
                report,
            );
        }
    }
    if let Some(value) = a("STABLE-RENDITION-ID").value()
        && !value.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=' | b'.' | b'_' | b'-')
        })
    {
        push_rule(
            RULE_MEDIA_INVALID_STABLE_RENDITION_ID,
            line,
            alloc::format!(
                "STABLE-RENDITION-ID={value:?} carries a character outside [a-zA-Z0-9+/=._-]"
            ),
            report,
        );
    }

    let instream = a("INSTREAM-ID");
    if v.media_type == Some(MediaType::ClosedCaptions) {
        let value = instream.value().unwrap_or_default();
        if !instream.present() {
            push_rule(
                RULE_MEDIA_MISSING_INSTREAM_ID,
                line,
                "INSTREAM-ID is required for TYPE=CLOSED-CAPTIONS".into(),
                report,
            );
        } else if !is_cc_instream_id(value) {
            push_rule(
                RULE_MEDIA_INVALID_INSTREAM_ID,
                line,
                alloc::format!("INSTREAM-ID={value:?} is not CC1..CC4 or SERVICE1..SERVICE63"),
                report,
            );
        }
        if a("URI").present() {
            push_rule(
                RULE_MEDIA_CLOSED_CAPTIONS_URI,
                line,
                "URI must not appear on TYPE=CLOSED-CAPTIONS".into(),
                report,
            );
        }
    } else if let Some(value) = instream.value()
        && !is_other_instream_id(value)
    {
        push_rule(
            RULE_MEDIA_INVALID_OTHER_INSTREAM_ID,
            line,
            alloc::format!("INSTREAM-ID={value:?} carries characters outside [A-Za-z0-9.]"),
            report,
        );
    }

    for name in ["LANGUAGE", "ASSOC-LANGUAGE"] {
        if let Some(value) = a(name).value()
            && !is_bcp47_language_tag(value)
        {
            push_rule(
                RULE_MEDIA_INVALID_LANGUAGE,
                line,
                alloc::format!("{name}={value:?} is not a BCP 47 language tag"),
                report,
            );
        }
    }
    if v.media_type.is_some_and(|t| t != MediaType::Video) && !a("LANGUAGE").present() {
        push_rule(
            RULE_MEDIA_MISSING_LANGUAGE,
            line,
            "LANGUAGE must be present on every non-VIDEO rendition (Apple item 8.10)".into(),
            report,
        );
    }

    let dialog = m.characteristics.iter().any(|c| c == ACCESSIBILITY_DIALOG);
    let sound = m.characteristics.iter().any(|c| c == ACCESSIBILITY_SOUND);
    if v.media_type == Some(MediaType::Subtitles) {
        if dialog && sound && !auto_yes {
            push_rule(
                RULE_MEDIA_ACCESSIBILITY_NOT_AUTOSELECT,
                line,
                "A deaf/hard-of-hearing subtitle rendition must have AUTOSELECT=YES (Apple item 4.6)".into(),
                report,
            );
        }
        if dialog != sound {
            push_rule(RULE_MEDIA_ACCESSIBILITY_CHARACTERISTICS, line, "A deaf/hard-of-hearing subtitle rendition must carry both accessibility characteristics (Apple item 4.5)".into(), report);
        }
        if forced.value() == Some("YES") && !auto_yes {
            push_rule(
                RULE_MEDIA_FORCED_NOT_AUTOSELECT,
                line,
                "A forced subtitle rendition should have AUTOSELECT=YES".into(),
                report,
            );
        }
    }
}

fn is_cc_instream_id(value: &str) -> bool {
    if let Some(n) = value.strip_prefix("CC") {
        return n.len() == CC_CHANNEL_DIGITS
            && n.bytes().all(|b| b.is_ascii_digit())
            && n.parse::<u8>()
                .is_ok_and(|n| (CC_CHANNEL_MIN..=CC_CHANNEL_MAX).contains(&n));
    }
    if let Some(n) = value.strip_prefix("SERVICE") {
        return !n.is_empty()
            && !n.starts_with('0')
            && n.bytes().all(|b| b.is_ascii_digit())
            && n.parse::<u8>()
                .is_ok_and(|n| (CC_SERVICE_MIN..=CC_SERVICE_MAX).contains(&n));
    }
    false
}

fn is_other_instream_id(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.')
}

/// BCP 47 basic shape with private-use (`x-...`) and grandfathered (`i-...`)
/// tags accepted; each subtag is 1-8 alphanumerics.
fn is_bcp47_language_tag(value: &str) -> bool {
    if value.is_empty() {
        return false;
    }
    let mut subtags = value.split('-');
    let primary = subtags.next().unwrap_or_default();
    if primary == "x" || primary == "i" {
        return value.split('-').skip(1).all(|s| {
            !s.is_empty()
                && s.len() <= BCP47_SUBTAG_MAX_LEN
                && s.bytes().all(|b| b.is_ascii_alphanumeric())
        });
    }
    (BCP47_PRIMARY_MIN_LEN..=BCP47_SUBTAG_MAX_LEN).contains(&primary.len())
        && primary.bytes().all(|b| b.is_ascii_alphabetic())
        && subtags.all(|s| {
            !s.is_empty()
                && s.len() <= BCP47_SUBTAG_MAX_LEN
                && s.bytes().all(|b| b.is_ascii_alphanumeric())
        })
}

/// A `(TYPE, GROUP-ID)` key. Different TYPEs with the same GROUP-ID are
/// different groups; this is the fix for the old invented GroupTypeMismatch
/// rule (issue #4878 round 1).
type GroupKey = (String, String);

fn type_key(t: MediaType) -> String {
    String::from(t.name())
}

fn group_key(v: &RenditionView<'_>) -> Option<GroupKey> {
    v.media_type
        .zip(v.group_id)
        .map(|(t, g)| (type_key(t), String::from(g)))
}

/// Attributes that must match between corresponding members of same-TYPE
/// groups. §4.4.6.1.1 exempts URI, CHANNELS, BIT-DEPTH,
/// STABLE-RENDITION-ID, INSTREAM-ID and SAMPLE-RATE. GROUP-ID and NAME are
/// identities (of the group and of the member), never comparable across
/// different groups.
fn comparable_member_attrs(attrs: &[(String, AttrValue)]) -> Vec<(String, String)> {
    let exempt = [
        "URI",
        "CHANNELS",
        "BIT-DEPTH",
        "STABLE-RENDITION-ID",
        "INSTREAM-ID",
        "SAMPLE-RATE",
        "GROUP-ID",
        "NAME",
    ];
    attrs
        .iter()
        .filter(|(name, _)| !exempt.contains(&name.as_str()))
        .map(|(name, value)| (name.clone(), String::from(value.as_str())))
        .collect()
}

fn check_groups(views: &[RenditionView<'_>], report: &mut Report) {
    let mut names: BTreeMap<GroupKey, BTreeSet<String>> = BTreeMap::new();
    let mut defaults: BTreeSet<GroupKey> = BTreeSet::new();
    let mut members: BTreeMap<GroupKey, BTreeSet<String>> = BTreeMap::new();
    // Per-group member attributes with §4.4.6.1.1's per-encoding exceptions
    // removed, used to compare corresponding members of same-TYPE groups.
    let mut member_attrs: BTreeMap<GroupKey, BTreeMap<String, Vec<(String, String)>>> =
        BTreeMap::new();
    let mut autoselects: BTreeMap<(GroupKey, String, String, bool, Vec<String>), usize> =
        BTreeMap::new();

    for v in views {
        let Some(key) = group_key(v) else {
            continue;
        };
        if let Some(name) = v.name
            && !names
                .entry(key.clone())
                .or_default()
                .insert(String::from(name))
        {
            push_rule(
                RULE_MEDIA_DUPLICATE_NAME,
                v.source_line,
                alloc::format!(
                    "Two members of group ({}, {:?}) share NAME={name:?}",
                    key.0,
                    key.1
                ),
                report,
            );
        }
        let default = Attr::of(v.attrs, "DEFAULT");
        if default.value() == Some("YES") && !defaults.insert(key.clone()) {
            push_rule(
                RULE_MEDIA_DUPLICATE_DEFAULT,
                v.source_line,
                alloc::format!(
                    "Group ({}, {:?}) has more than one DEFAULT=YES member",
                    key.0,
                    key.1
                ),
                report,
            );
        }
        let member_name = String::from(v.name.unwrap_or_default());
        members
            .entry(key.clone())
            .or_default()
            .insert(member_name.clone());
        member_attrs
            .entry(key.clone())
            .or_default()
            .insert(member_name, comparable_member_attrs(v.attrs));

        let autoselect = Attr::of(v.attrs, "AUTOSELECT");
        if autoselect.value() == Some("YES") {
            let m = v.rendition;
            let selection_key = (
                key,
                m.language.clone().unwrap_or_default(),
                m.assoc_language.clone().unwrap_or_default(),
                m.forced,
                m.characteristics.clone(),
            );
            if autoselects.insert(selection_key, v.source_line).is_some() {
                push_rule(
                    RULE_MEDIA_AUTOSELECT_NOT_DISTINCT,
                    v.source_line,
                    "Two AUTOSELECT=YES members of one group have identical selection attributes"
                        .into(),
                    report,
                );
            }
        }
    }

    // Same TYPE, different GROUP-ID, different member sets (§4.4.6.1.1).
    // Keying on (TYPE,GROUP-ID) means a SUBTITLES "g" is never compared with
    // an AUDIO "g".
    let mut by_type: BTreeMap<String, Vec<(&GroupKey, &BTreeSet<String>)>> = BTreeMap::new();
    for (key, set) in &members {
        by_type.entry(key.0.clone()).or_default().push((key, set));
    }
    for groups in by_type.values() {
        for (key, set) in groups {
            let attrs = member_attrs.get(*key);
            let differs = groups.iter().any(|(other, others)| {
                if *other == *key {
                    return false;
                }
                if *others != *set {
                    return true;
                }
                // Same member set: every corresponding member must have
                // identical attributes except the six per-encoding ones.
                match attrs {
                    Some(ours) => member_attrs
                        .get(*other)
                        .is_some_and(|theirs| *ours != *theirs),
                    None => false,
                }
            });
            if differs {
                let line = views
                    .iter()
                    .find(|v| group_key(v).as_ref() == Some(*key))
                    .map_or(1, |v| v.source_line);
                push_rule(
                    RULE_MEDIA_GROUP_MEMBERS_DIFFER,
                    line,
                    alloc::format!(
                        "Groups of {} TYPE have different members or non-exempt member attributes ({:?})",
                        key.0,
                        key.1
                    ),
                    report,
                );
            }
        }
    }
}

/// Group reference from a variant's raw attribute, honouring the
/// quoted/unquoted distinction: bare `NONE` is the enumerated value;
/// quoted `"NONE"` is a group named NONE.
fn group_ref(attrs: &[(String, AttrValue)], name: &str) -> Option<String> {
    attrs.iter().find(|(n, _)| n == name).and_then(|(_, v)| {
        if name == "CLOSED-CAPTIONS" && !v.is_quoted() && v.as_str() == "NONE" {
            None
        } else {
            Some(String::from(v.as_str()))
        }
    })
}

fn group_exists(views: &[RenditionView<'_>], t: MediaType, gid: &str) -> bool {
    views
        .iter()
        .any(|v| v.media_type == Some(t) && v.group_id == Some(gid))
}

fn check_variants(pl: &TolerantMasterPlaylist, views: &[RenditionView<'_>], report: &mut Report) {
    let mut none_lines = Vec::new();
    for (index, v) in pl.variants.iter().enumerate() {
        let source = pl.variant_source(index).expect("one source per variant");
        let attrs = source.attrs();
        let line = source.line();
        let refs = [
            (MediaType::Audio, group_ref(attrs, "AUDIO")),
            (MediaType::Video, group_ref(attrs, "VIDEO")),
            (MediaType::Subtitles, group_ref(attrs, "SUBTITLES")),
            (
                MediaType::ClosedCaptions,
                match &v.closed_captions {
                    Some(ClosedCaptionsRef::Group(g)) => Some(g.clone()),
                    _ => group_ref(attrs, "CLOSED-CAPTIONS"),
                },
            ),
        ];
        for (t, gid) in refs {
            if let Some(gid) = gid {
                if !group_exists(views, t, &gid) {
                    push_rule(
                        RULE_MEDIA_DANGLING_GROUP,
                        line,
                        alloc::format!("{} group {gid:?} is not declared by EXT-X-MEDIA", t.name()),
                        report,
                    );
                }
            } else if t == MediaType::ClosedCaptions {
                // Bare CLOSED-CAPTIONS=NONE is the enumerated value.
                let is_none = attrs.iter().any(|(n, val)| {
                    n == "CLOSED-CAPTIONS" && !val.is_quoted() && val.as_str() == "NONE"
                });
                if is_none {
                    none_lines.push(line);
                }
            }
        }
    }

    if !none_lines.is_empty() && none_lines.len() != pl.variants.len() {
        for (index, _) in pl.variants.iter().enumerate() {
            let source = pl.variant_source(index).expect("one source per variant");
            let is_none = source.attrs().iter().any(|(n, val)| {
                n == "CLOSED-CAPTIONS" && !val.is_quoted() && val.as_str() == "NONE"
            });
            if !is_none {
                push_rule(
                    RULE_MEDIA_CC_NONE_MIXED,
                    source.line(),
                    "CLOSED-CAPTIONS=NONE must appear on all variants or none of them".into(),
                    report,
                );
            }
        }
    }

    // §4.4.6.3: an I-FRAME-STREAM-INF VIDEO attribute names a rendition
    // group which must be declared with TYPE=VIDEO.
    for (index, _) in pl.iframe_variants.iter().enumerate() {
        let source = pl
            .iframe_variant_source(index)
            .expect("one source per I-frame variant");
        if let Some(gid) = group_ref(source.attrs(), "VIDEO")
            && !group_exists(views, MediaType::Video, &gid)
        {
            push_rule(
                RULE_MEDIA_DANGLING_GROUP,
                source.line(),
                alloc::format!(
                    "VIDEO group {gid:?} named by EXT-X-I-FRAME-STREAM-INF is not declared by EXT-X-MEDIA"
                ),
                report,
            );
        }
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
