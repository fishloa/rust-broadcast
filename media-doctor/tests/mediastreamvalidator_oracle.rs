//! Apple `mediastreamvalidator` as an independent HLS conformance oracle
//! (issue #870, part of the #866 epic).
//!
//! `media-doctor`'s own `check_hls_playlist`/`check_hls_playlist` encode *our*
//! reading of RFC 8216/8216bis. Validating our own renderer with our own
//! checker is circular — a shared misreading of the spec passes both sides
//! (this is exactly how a hard-coded `EXT-X-VERSION = 9` over-declaration
//! survived undetected). `mediastreamvalidator` 1.25.36 is Apple's own HLS
//! conformance tool — the reference client's own validator — and is wired in
//! here as a genuinely independent second opinion.
//!
//! ## Tool shape (reverse-engineered during calibration, `-h`/`--help` does
//! not document the JSON schema)
//!
//! `mediastreamvalidator [--parse-playlist-only] --quiet -t <secs> -O
//! <path.json> <entry.m3u8>`, run with `current_dir` set to the directory
//! holding the playlist (and any real files it references), so a **relative
//! entry filename** resolves relative URIs exactly the way a real HTTP
//! origin's client would resolve them against the request URL.
//!
//! - **Exit code is always 0** — even on `parseFailed: true`. The JSON at
//!   `-O`'s path is the only authoritative signal; this harness always reads
//!   it, never the process exit status.
//! - **`--parse-playlist-only` (`-p`) does not fetch segment bytes at all**,
//!   for a Media Playlist *or* one recursively reached through a
//!   Multivariant Playlist's variants — it is purely playlist-*text*
//!   parsing, including of the whole referenced Playlist tree. It does
//!   **not** catch rules that need the segment's actual content or even just
//!   its byte length (e.g. `EXTINF` vs `#EXT-X-TARGETDURATION`, checked
//!   in `malformed_playlist_is_rejected` below only under a full run).
//! - **Every finding is a `"messages"` array**, either at the JSON root (a
//!   Multivariant-Playlist-level or Content-Steering-level problem) or
//!   nested under a `variants[i]`/`discontinuities[i]/segments[j]`/
//!   `validations[i]` entry. Each message carries `errorComment`,
//!   `errorDomain`, `errorRequirementLevel`, and (usually) `errorDetail`.
//! - **`errorRequirementLevel`**: empirically, `1` marks RFC "MUST"/
//!   "REQUIRED" language (a real conformance violation); `2` marks
//!   "SHOULD"/"RECOMMENDED" (a recommendation, not gated here — see
//!   [`Finding::is_error`]). A hard parse failure (missing `#EXTM3U`) instead
//!   surfaces as top-level `"parseFailed": true` plus a `CoreMediaErrorDomain`
//!   message — also treated as an error regardless of its numeric level.
//! - **A live Media Playlist (no `#EXT-X-ENDLIST`) blocks** waiting for a
//!   reload up to the default 300s timeout, even under `-p` — always pass an
//!   explicit low `-t`.
//!
//! ## Calibration (`spec_fixtures_calibrate`)
//!
//! Run first, against `private/fixtures/hls/spec/` (the RFC's own §9 example
//! playlists, committed for issue #869): if the validator rejected one of
//! these, the invocation above would be wrong, not the fixture. It doesn't —
//! every MUST-level finding across all 8 parseable spec fixtures is one of a
//! small number of *documented, explained* standalone-validation artifacts
//! (see [`is_known_standalone_artifact`]), never something new. `9.10`/`9.11`
//! are excluded outright (same reason `hls_fixture_corpus.rs` in `transmux`
//! excludes them): both embed the RFC's own bare `...` elision line, which
//! isn't `#`-prefixed and is read as a Media Segment URI with no preceding
//! `#EXTINF` — a permanent, genuine parse error, not a fixture defect.
//!
//! ## Local invocation (documented in the workspace `CLAUDE.md` command list)
//!
//! ```text
//! cargo test -p media-doctor --test mediastreamvalidator_oracle --all-features --locked
//! ```
//!
//! Requires macOS with `mediastreamvalidator` on `PATH` (Apple's Additional
//! Tools for Xcode, `/usr/local/bin/mediastreamvalidator`); every test in
//! this file skips itself — loudly, via `eprintln!` naming the reason — when
//! the binary is absent, so `cargo test` stays green on Linux/CI. Run with
//! `--nocapture` to see the skip line (and, on `spec_fixtures_calibrate`, the
//! full per-fixture finding dump) without a failure forcing it out.
//! `REQUIRE_MSV=1` turns that skip into a hard failure, for the macOS job
//! that owns the tool.

#![cfg(feature = "serde")]

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use broadcast_core::cenc::CencScheme;
use broadcast_hls::{
    AttrValue, DecimalSeconds, IFrameVariant, LowLatencyConfig, MasterPlaylist, MediaPlaylist,
    MediaSegment, PartSpec, Variant, cenc_ext_x_key,
};
use media_doctor::{Report, check_hls_playlist};
use serde_json::Value;
use test_harness::cli_run::{Output, run_bytes};
use transmux::cli::{Opts, OutputFormat};

/// Hard deadline for a `--version` availability probe.
/// Margin added to the validator's own `-t` timeout to form the hard kill
/// deadline (a tool that overruns it is killed and the test fails loudly).
const VALIDATOR_MARGIN: Duration = Duration::from_secs(30);

// ── Fixture + scratch-dir plumbing (mirrors transmux/tests/golden_gate.rs) ──

fn repo_fixture(rel: &str) -> PathBuf {
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/..")).join(rel)
}

fn ts_fixture_bytes() -> Vec<u8> {
    fs::read(repo_fixture("fixtures/ts/h264-aac.ts")).expect("h264-aac.ts fixture must exist")
}

use test_fixtures::process::scratch_dir;

// ── External-tool availability gate ─────────────────────────────────────────

fn validator_available() -> bool {
    test_fixtures::process::msv::available()
}

/// Skip this test cleanly, but LOUDLY: a silently-skipped oracle reads as a
/// pass, which is worse than no oracle at all (issue #870).
macro_rules! skip_unless_validator_available {
    () => {
        if !validator_available() {
            eprintln!(
                "SKIP mediastreamvalidator_oracle: `mediastreamvalidator` not on PATH \
                 (macOS-only Apple HLS conformance tool; see CLAUDE.md's command list). \
                 This test is a no-op result on this host, not real coverage — run it on \
                 macOS to get the genuine check."
            );
            return;
        }
    };
}

// ── Running the tool + classifying its JSON output ──────────────────────────

/// One `"messages"` entry from the validator's JSON, plus the JSON-pointer-ish
/// path it was nested at (for readable failure output).
#[derive(Debug, Clone)]
struct Finding {
    path: String,
    comment: String,
    detail: Option<String>,
    level: i64,
    domain: String,
}

impl Finding {
    /// Gate on this finding: `errorRequirementLevel <= 1` is RFC "MUST"/
    /// "REQUIRED" language — a real conformance error. `>= 2` is SHOULD/MAY
    /// language (e.g. `CoreMediaErrorDomain`'s own "Unrecognized attribute in
    /// #EXT-X-KEY", empirically level 2) — a recommendation, not gated. A
    /// hard parse failure (top-level `"parseFailed": true`) is folded into
    /// `level` by [`collect_findings`] (forced to `1`) rather than checked
    /// here via `errorDomain`, because `CoreMediaErrorDomain` alone is NOT a
    /// reliable severity signal — it also carries non-fatal level-2 findings.
    fn is_error(&self) -> bool {
        self.level <= 1
    }
}

impl std::fmt::Display for Finding {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "[{}] level={} {}: {}",
            self.path, self.level, self.domain, self.comment
        )?;
        if let Some(d) = &self.detail {
            write!(f, " ({d})")?;
        }
        Ok(())
    }
}

/// Run `mediastreamvalidator` over `entry` (a playlist filename inside
/// `dir`), returning every finding anywhere in its JSON output.
///
/// `parse_only` selects `--parse-playlist-only` (pure text-parse, no segment
/// or sub-manifest byte fetch — see module docs) vs a full validation run
/// (segment files are opened and decoded). `timeout_secs` is passed as `-t`;
/// always pass a low explicit value (a live/no-`#EXT-X-ENDLIST`
/// Media Playlist otherwise blocks for the 300s default waiting for a reload
/// that a static fixture file will never produce).
fn run_validator(dir: &Path, entry: &str, parse_only: bool, timeout_secs: u32) -> Vec<Finding> {
    let json = test_fixtures::process::msv::MsvRun::new(dir, entry)
        .parse_only(parse_only)
        .timeout(Duration::from_secs(u64::from(timeout_secs)))
        .deadline(Duration::from_secs(u64::from(timeout_secs)) + VALIDATOR_MARGIN)
        .run();
    let mut findings = Vec::new();
    collect_findings(&json, "$", &mut findings);
    findings
}

/// Recursively walk the JSON tree collecting every `"messages"` array,
/// wherever it is nested (root, `variants[i]`, `discontinuities[i]/
/// segments[j]`, `validations[i]`, `validations[i]/steeringManifests[k]`,
/// ...) — the schema nests findings at whichever level they apply to, and is
/// not documented anywhere, so this walks generically rather than hardcoding
/// one path per finding kind.
fn collect_findings(value: &Value, path: &str, out: &mut Vec<Finding>) {
    match value {
        Value::Object(map) => {
            // A hard parse failure (missing `#EXTM3U`, calibrated in
            // `missing_extm3u_header_is_rejected`) marks the *object*
            // `"parseFailed": true`, not each message individually — fold it
            // into every sibling message's effective level here so
            // `Finding::is_error` can stay a plain `level <= 1` check.
            let parse_failed = map
                .get("parseFailed")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if let Some(Value::Array(messages)) = map.get("messages") {
                for m in messages {
                    let level = m
                        .get("errorRequirementLevel")
                        .and_then(Value::as_i64)
                        .unwrap_or(0);
                    out.push(Finding {
                        path: path.to_string(),
                        comment: m
                            .get("errorComment")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                        detail: m
                            .get("errorDetail")
                            .and_then(Value::as_str)
                            .map(str::to_string),
                        level: if parse_failed { 1 } else { level },
                        domain: m
                            .get("errorDomain")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                    });
                }
            }
            for (k, v) in map {
                if k == "messages" {
                    continue;
                }
                collect_findings(v, &format!("{path}/{k}"), out);
            }
        }
        Value::Array(items) => {
            for (i, v) in items.iter().enumerate() {
                collect_findings(v, &format!("{path}[{i}]"), out);
            }
        }
        _ => {}
    }
}

fn errors(findings: &[Finding]) -> Vec<&Finding> {
    findings.iter().filter(|f| f.is_error()).collect()
}

/// The gate: fail loudly, listing every error-level finding not excused by
/// `ignore`, if any exist.
fn assert_zero_errors_ignoring(
    findings: &[Finding],
    context: &str,
    ignore: impl Fn(&Finding) -> bool,
) {
    let errs: Vec<&Finding> = errors(findings)
        .into_iter()
        .filter(|f| !ignore(f))
        .collect();
    assert!(
        errs.is_empty(),
        "{context}: mediastreamvalidator reported {} error-level finding(s):\n{}",
        errs.len(),
        errs.iter()
            .map(|f| f.to_string())
            .collect::<Vec<_>>()
            .join("\n"),
    );
}

/// The gate: fail loudly, listing every error-level finding, if any exist.
fn assert_zero_errors(findings: &[Finding], context: &str) {
    assert_zero_errors_ignoring(findings, context, |_| false);
}

// ── Calibration: the spec's own example playlists must validate clean ──────

/// Findings this harness treats as **explained artifacts of validating a
/// single spec-example file standalone**, not real conformance defects.
/// Every one of these is discussed in the module doc / `fixtures/hls/
/// PROVENANCE.md`; anything NOT matched here fails `spec_fixtures_calibrate`
/// loudly, on the assumption that an unexplained MUST-level finding against
/// an RFC-authored example means the *invocation* is wrong.
fn is_known_standalone_artifact(f: &Finding) -> bool {
    match f.comment.as_str() {
        // 9.4/9.5/9.6/9.7/9.12 (Multivariant Playlists) reference sibling
        // Media Playlists that were never committed — issue #869's fixture
        // set is deliberately playlist-text-only (see fixtures/hls/PROVENANCE.md). Even
        // under `--parse-playlist-only`, the validator still tries to open
        // every referenced Playlist (it walks the whole Playlist *tree*, not
        // just the entry file) and reports this when one doesn't exist. A
        // multivariant playlist a caller wants fully validated has to supply
        // real child playlists — exactly what `origin_multivariant_shape_
        // validates_clean` below does for our OWN renders.
        "Playlist does not exist at the specified path." => true,
        // 9.12's `EXT-X-CONTENT-STEERING` `SERVER-URI` is itself an
        // illustrative path (`/steering?video=00012`) with no backing file
        // in this fixture set, so it resolves to nothing.
        "Zero length steering manifest" | "Illegal MIME type" => true,
        // 9.6/9.7 use `CODECS="..."` — the RFC's own editorial elision
        // marker (the same artifact `fixtures/hls/PROVENANCE.md` documents for the bare
        // `...` lines in 9.10/9.11), reused here *inline* as a placeholder
        // attribute value rather than a real RFC 6381 codec string.
        "Unrecognized codec" if f.detail.as_deref() == Some("Codec: ...") => true,
        // 9.12 deliberately defines Pathway `CDN-A`'s audio group "A"
        // (`NAME="English"`) and Pathway `CDN-B`'s audio group "B"
        // (`NAME="ENGLISH"`) with different members — that per-Pathway
        // difference is the entire point of Content Steering.
        // mediastreamvalidator's classic same-`TYPE`-group-consistency rule
        // predates Content Steering and doesn't know pathway scoping, so the
        // RFC's own example trips it.
        "Each Group of the same TYPE MUST have the same set of members" => true,
        _ => false,
    }
}

/// The 8 committed `private/fixtures/hls/spec/*.m3u8` files that actually parse (see
/// `fixtures/hls/PROVENANCE.md`'s Tier 1 table). `9.10-daterange-scte35.m3u8`
/// and `9.11-low-latency-playlist.m3u8` are excluded on purpose: both embed
/// the RFC's own bare `...` elision line mid-playlist, which is not
/// `#`-prefixed and so parses as a Media Segment URI with no preceding
/// `#EXTINF` — a genuine, permanent parse error, not a fixture defect (the
/// same reasoning `broadcast-hls/tests/it/hls_fixture_corpus.rs` already documents
/// for excluding them from ITS parse-completeness assertions).
const SPEC_FIXTURES: &[&str] = &[
    "9.1-simple-media-playlist.m3u8",
    "9.2-live-media-playlist-https.m3u8",
    "9.3-encrypted-media-segments.m3u8",
    "9.4-multivariant-playlist.m3u8",
    "9.5-multivariant-with-iframes.m3u8",
    "9.6-multivariant-alternative-audio.m3u8",
    "9.7-multivariant-alternative-video.m3u8",
    "9.12-content-steering.m3u8",
    // 9.10-daterange-scte35.m3u8, 9.11-low-latency-playlist.m3u8: excluded,
    // see doc comment above.
];

#[test]
fn spec_fixtures_calibrate() {
    skip_unless_validator_available!();

    let Some(spec_dir) = test_fixtures::require("hls/spec", "mediastreamvalidator_oracle") else {
        return;
    };

    for name in SPEC_FIXTURES {
        // `-t 5`: 9.2 is a "live" playlist (no `#EXT-X-ENDLIST`) per the RFC
        // example; without an explicit low timeout the validator blocks for
        // its 300s default waiting for a reload of a file that will never
        // change (an issue #870 calibration finding — see module docs).
        let findings = run_validator(&spec_dir, name, true, 5);

        eprintln!("=== {name} ===");
        if findings.is_empty() {
            eprintln!("  (clean)");
        }
        for f in &findings {
            eprintln!("  {f}");
        }

        let unexplained: Vec<&Finding> = findings
            .iter()
            .filter(|f| f.is_error() && !is_known_standalone_artifact(f))
            .collect();
        assert!(
            unexplained.is_empty(),
            "{name}: unexplained mediastreamvalidator error(s) against an \
             RFC-authored example — the invocation is probably wrong, not \
             the fixture:\n{}",
            unexplained
                .iter()
                .map(|f| f.to_string())
                .collect::<Vec<_>>()
                .join("\n"),
        );
    }
}

// ── Negative proof: the harness must actually bite ──────────────────────────

/// `bad-extinf.m3u8` declares `EXTINF:15.0` against `TARGETDURATION:10` — RFC
/// 8216 §4.3.3.1 MUST. Calibration finding: `--parse-playlist-only` does
/// NOT evaluate this rule (it needs the segment to be processed); a full
/// validation run does. We supply the workspace's own real committed MPEG-TS
/// capture as the segment bytes so the validator has something genuinely
/// decodable to open — its content is irrelevant to this particular rule,
/// but a garbage/empty file would trip an unrelated "can't decode segment"
/// finding and muddy the proof.
#[test]
fn malformed_playlist_is_rejected() {
    skip_unless_validator_available!();

    let dir = scratch_dir("malformed-bad-extinf");
    fs::copy(
        repo_fixture("fixtures/hls/bad-extinf.m3u8"),
        dir.join("playlist.m3u8"),
    )
    .expect("copy bad-extinf.m3u8");
    fs::write(dir.join("seg0.ts"), ts_fixture_bytes()).expect("write seg0.ts");

    let findings = run_validator(&dir, "playlist.m3u8", false, 20);
    let errs = errors(&findings);
    assert!(
        !errs.is_empty(),
        "harness must FAIL on a deliberately malformed playlist (bad-extinf.m3u8) \
         — got zero error-level findings, which means this harness cannot be \
         trusted to catch a real regression"
    );
    assert!(
        errs.iter().any(|f| f
            .comment
            .contains("MUST be less than or equal to the target duration")),
        "expected the EXTINF > TARGETDURATION MUST-violation specifically, got:\n{}",
        errs.iter()
            .map(|f| f.to_string())
            .collect::<Vec<_>>()
            .join("\n"),
    );
}

/// `missing-extm3u.m3u8` has no `#EXTM3U` header at all — a hard syntax
/// error the validator must reject even in `--parse-playlist-only` mode
/// (pure text parsing catches this; no segment needs to exist).
#[test]
fn missing_extm3u_header_is_rejected() {
    skip_unless_validator_available!();

    let dir = scratch_dir("malformed-missing-extm3u");
    fs::copy(
        repo_fixture("fixtures/hls/missing-extm3u.m3u8"),
        dir.join("playlist.m3u8"),
    )
    .expect("copy missing-extm3u.m3u8");

    let findings = run_validator(&dir, "playlist.m3u8", true, 5);
    let errs = errors(&findings);
    assert!(
        !errs.is_empty(),
        "harness must FAIL on a playlist missing #EXTM3U — got zero error-level findings"
    );
    assert!(
        errs.iter().any(|f| f.comment.contains("EXTM3U")),
        "expected a missing-#EXTM3U finding specifically, got:\n{}",
        errs.iter()
            .map(|f| f.to_string())
            .collect::<Vec<_>>()
            .join("\n"),
    );
}

// ── Positive proof: every shape the origin can render passes clean ─────────

/// Classic TS-HLS (MPEG-2 TS media segments + `.m3u8`), rendered through the
/// SAME `transmux::cli::run_bytes` code path the shipped `transmux` binary
/// uses, from the workspace's real committed H.264/AAC TS capture — not a
/// hand-typed playlist. Full (non-`-p`) validation: real segment bytes are
/// opened and decoded, so this exercises both playlist-syntax rules AND
/// segment-content rules (the ones `--parse-playlist-only` cannot reach —
/// see `malformed_playlist_is_rejected` above).
#[test]
fn origin_ts_hls_output_validates_clean() {
    skip_unless_validator_available!();

    let ts = ts_fixture_bytes();
    let out = run_bytes(
        &ts,
        &Opts {
            format: OutputFormat::TsHls,
            segment_duration: 1,
            ..Opts::default()
        },
    )
    .expect("run_bytes TS -> TS-HLS");
    let (playlist, segments) = match out {
        Output::Manifest { text, segments } => (text, segments),
        _ => panic!("TS-HLS must produce a manifest + segments"),
    };

    let dir = scratch_dir("origin-ts-hls");
    fs::write(dir.join("out.m3u8"), &playlist).expect("write playlist");
    for (name, bytes) in &segments {
        fs::write(dir.join(name), bytes).expect("write segment");
    }

    let findings = run_validator(&dir, "out.m3u8", false, 30);
    assert_zero_errors(&findings, "origin TS-HLS output");
}

/// CMAF-HLS (fMP4 init + media segments + `.m3u8`), same real-capture /
/// same-code-path approach as the TS-HLS case above.
#[test]
fn origin_cmaf_hls_output_validates_clean() {
    skip_unless_validator_available!();

    let ts = ts_fixture_bytes();
    let out = run_bytes(
        &ts,
        &Opts {
            format: OutputFormat::Hls,
            segment_duration: 1,
            ..Opts::default()
        },
    )
    .expect("run_bytes TS -> CMAF-HLS");
    let (playlist, segments) = match out {
        Output::Manifest { text, segments } => (text, segments),
        _ => panic!("CMAF-HLS must produce a manifest + segments"),
    };

    let dir = scratch_dir("origin-cmaf-hls");
    fs::write(dir.join("out.m3u8"), &playlist).expect("write playlist");
    for (name, bytes) in &segments {
        fs::write(dir.join(name), bytes).expect("write segment");
    }

    let findings = run_validator(&dir, "out.m3u8", false, 30);
    assert_zero_errors(&findings, "origin CMAF-HLS output");
}

/// The validator against fMP4 HLS written by FFmpeg and Bento4
/// (`fixtures/mp4/cmaf-tools/PROVENANCE.md`): the calibration that what it
/// accepts is what two other writers produce, so a clean run on this
/// workspace's own output means the same thing.
#[test]
fn tool_written_hls_fmp4_validates_clean() {
    skip_unless_validator_available!();

    for (dir, playlist) in [
        ("ffmpeg-hls-avc-aac", "out.m3u8"),
        ("ffmpeg-hls-hevc-ac3", "out.m3u8"),
        ("bento4-dash/video/avc1", "media.m3u8"),
        ("bento4-dash/audio/und/mp4a.40.2", "media.m3u8"),
    ] {
        let dir_path = repo_fixture(&format!("fixtures/mp4/cmaf-tools/{dir}"));
        let findings = run_validator(&dir_path, playlist, false, 30);
        assert_zero_errors(&findings, dir);
    }
}

/// This workspace's CMAF-HLS output from a real B-frame MP4 (video with
/// reordering, AAC): the same segments the CLI writes for any source.
#[test]
fn origin_cmaf_hls_output_from_a_b_frame_mp4_validates_clean() {
    skip_unless_validator_available!();

    let mp4 = fs::read(repo_fixture("fixtures/mp4/cmaf-tools/src/avc-aac.mp4"))
        .expect("avc-aac.mp4 fixture must exist");
    let out = run_bytes(
        &mp4,
        &Opts {
            format: OutputFormat::Hls,
            segment_duration: 1,
            ..Opts::default()
        },
    )
    .expect("run_bytes MP4 -> CMAF-HLS");
    let (playlist, segments) = match out {
        Output::Manifest { text, segments } => (text, segments),
        _ => panic!("CMAF-HLS must produce a manifest + segments"),
    };

    let dir = scratch_dir("origin-cmaf-hls-b-frames");
    fs::write(dir.join("out.m3u8"), &playlist).expect("write playlist");
    for (name, bytes) in &segments {
        fs::write(dir.join(name), bytes).expect("write segment");
    }

    let findings = run_validator(&dir, "out.m3u8", false, 30);
    assert_zero_errors(&findings, "origin CMAF-HLS output from a B-frame MP4");
}

/// A Multivariant Playlist shape (`broadcast_hls::MasterPlaylist`) with real
/// child Media Playlists written alongside it, so the validator's recursive
/// Playlist-tree walk resolves cleanly (unlike the standalone spec fixtures
/// above, which reference files that were never meant to exist). Structural
/// (`--parse-playlist-only`) coverage only: generating byte-valid multi-
/// rendition CMAF content for every leaf here would need real per-rendition
/// encodes, which is out of scope for a playlist-shape check — the segment-
/// content rules are already exercised end-to-end by the two `origin_*`
/// tests above.
#[test]
fn origin_multivariant_shape_validates_clean() {
    skip_unless_validator_available!();

    let dir = scratch_dir("origin-multivariant");

    // Two variants, each pointing at a real (if minimal) child Media
    // Playlist — matching the shape `transmux`'s TS-HLS/CMAF-HLS packagers
    // never emit themselves (they only ever produce ONE Media Playlist),
    // but `broadcast-hls` callers (e.g. an ABR origin) can build directly.
    let child = MediaPlaylist {
        version: 3,
        target_duration: 6,
        segments: vec![MediaSegment {
            uri: "seg0.ts".into(),
            duration: DecimalSeconds::new(6.0).unwrap(),
            ..Default::default()
        }],
        endlist: true,
        ..Default::default()
    };
    fs::write(dir.join("low.m3u8"), child.to_m3u8().unwrap()).expect("write low.m3u8");
    fs::write(dir.join("hi.m3u8"), child.to_m3u8().unwrap()).expect("write hi.m3u8");

    let master = MasterPlaylist {
        media: vec![],
        variants: vec![
            Variant {
                bandwidth: 1_280_000,
                average_bandwidth: None,
                frame_rate: None,
                codecs: Some("avc1.64001f,mp4a.40.2".into()),
                resolution: Some((640, 360)),
                uri: "low.m3u8".into(),
                audio: None,
                video: None,
                subtitles: None,
                closed_captions: None,
                extra_attrs: vec![],
                source_line: 0,
                source_attrs: vec![],
            },
            Variant {
                bandwidth: 2_560_000,
                average_bandwidth: None,
                frame_rate: None,
                codecs: Some("avc1.64001f,mp4a.40.2".into()),
                resolution: Some((1280, 720)),
                uri: "hi.m3u8".into(),
                audio: None,
                video: None,
                subtitles: None,
                closed_captions: None,
                extra_attrs: vec![],
                source_line: 0,
                source_attrs: vec![],
            },
        ],
        ..Default::default()
    };
    fs::write(dir.join("master.m3u8"), master.to_m3u8().unwrap()).expect("write master.m3u8");

    let findings = run_validator(&dir, "master.m3u8", true, 5);
    assert_zero_errors(&findings, "origin multivariant shape");
}

/// Unmodeled RFC 8216bis quoted-string `#EXT-X-STREAM-INF` attributes
/// (`AUDIO`/`SUBTITLES`/`CLOSED-CAPTIONS`) that round-trip through
/// `Variant::extra_attrs` (issue #1045 / audit BH-C1). Each of these MUST
/// byte-wise match the `GROUP-ID` of a real `#EXT-X-MEDIA` tag elsewhere in
/// the Multivariant Playlist (spec text: "matched using a byte-for-byte
/// comparison") — an independent, real-world proof that the quoting bug is
/// not cosmetic: `AUDIO=aud1` (bare) fails to associate with
/// `GROUP-ID="aud1"` under a strict parser, exactly like the real
/// `bipbop-fmp4-hevc` fixture's `AUDIO="a1"` did before the fix.
#[test]
fn origin_variant_quoted_group_attrs_validates_clean() {
    skip_unless_validator_available!();

    let dir = scratch_dir("origin-quoted-group-attrs");

    let leaf = MediaPlaylist {
        version: 3,
        target_duration: 6,
        segments: vec![MediaSegment {
            uri: "seg0.ts".into(),
            duration: DecimalSeconds::new(6.0).unwrap(),
            ..Default::default()
        }],
        endlist: true,
        ..Default::default()
    };
    fs::write(dir.join("hi.m3u8"), leaf.to_m3u8().unwrap()).expect("write hi.m3u8");
    fs::write(dir.join("audio.m3u8"), leaf.to_m3u8().unwrap()).expect("write audio.m3u8");
    fs::write(dir.join("sub.m3u8"), leaf.to_m3u8().unwrap()).expect("write sub.m3u8");

    let master = MasterPlaylist {
        extra_tags: vec![
            "#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aud1\",NAME=\"English\",DEFAULT=YES,\
             AUTOSELECT=YES,URI=\"audio.m3u8\""
                .to_string(),
            "#EXT-X-MEDIA:TYPE=SUBTITLES,GROUP-ID=\"sub1\",NAME=\"English\",DEFAULT=YES,\
             AUTOSELECT=YES,URI=\"sub.m3u8\""
                .to_string(),
            "#EXT-X-MEDIA:TYPE=CLOSED-CAPTIONS,GROUP-ID=\"cc1\",NAME=\"English\",DEFAULT=YES,\
             AUTOSELECT=YES,INSTREAM-ID=\"CC1\""
                .to_string(),
        ],
        media: vec![],
        variants: vec![Variant {
            bandwidth: 2_560_000,
            average_bandwidth: None,
            frame_rate: None,
            codecs: Some("avc1.64001f,mp4a.40.2".into()),
            resolution: Some((1280, 720)),
            uri: "hi.m3u8".into(),
            audio: None,
            video: None,
            subtitles: None,
            closed_captions: None,
            extra_attrs: vec![
                (
                    "AUDIO".to_string(),
                    AttrValue::for_attr("AUDIO", "aud1").expect("known-good literal"),
                ),
                (
                    "CLOSED-CAPTIONS".to_string(),
                    AttrValue::for_attr("CLOSED-CAPTIONS", "cc1").expect("known-good literal"),
                ),
                (
                    "SUBTITLES".to_string(),
                    AttrValue::for_attr("SUBTITLES", "sub1").expect("known-good literal"),
                ),
            ],
            source_line: 0,
            source_attrs: vec![],
        }],
        ..Default::default()
    };
    fs::write(dir.join("master.m3u8"), master.to_m3u8().unwrap()).expect("write master.m3u8");

    let findings = run_validator(&dir, "master.m3u8", true, 5);
    assert_zero_errors(
        &findings,
        "origin quoted AUDIO/SUBTITLES/CLOSED-CAPTIONS group attrs",
    );
    // `assert_zero_errors` alone doesn't bite here: the validator classifies
    // the pre-fix "AUDIO=aud1"/"CLOSED-CAPTIONS=cc1"/"SUBTITLES=sub1"
    // (unquoted) defect at `errorRequirementLevel: 4` (below the `<= 1`
    // threshold `Finding::is_error` gates on), not as a `MUST`-level error —
    // but it is unambiguous, independent, oracle-confirmed evidence of the
    // exact bug (verified by calibration: `AUDIO: missing quotes` /
    // `CLOSED-CAPTIONS: missing quotes or illegal value` / `SUBTITLES:
    // missing quotes`, one per unquoted attribute, on the unfixed renderer).
    let quote_findings: Vec<&Finding> = findings
        .iter()
        .filter(|f| f.comment.contains("missing quotes"))
        .collect();
    assert!(
        quote_findings.is_empty(),
        "mediastreamvalidator reported missing-quotes finding(s) on a rendered \
         #EXT-X-STREAM-INF (AUDIO/CLOSED-CAPTIONS/SUBTITLES must render quoted \
         per RFC 8216bis §4.4.6.2 — issue #1045):\n{}",
        quote_findings
            .iter()
            .map(|f| f.to_string())
            .collect::<Vec<_>>()
            .join("\n"),
    );
}

/// A private `X-`-prefixed quoted-string attribute — unknown to
/// `broadcast-hls`'s known-attribute table — must keep its quotes exactly
/// through a real render, and the resulting playlist must still validate
/// clean (issue #1045: `AttrValue` now records the true wire quoting
/// directly, so an unrecognized attribute name is no longer a special
/// case that loses quoting).
#[test]
fn origin_variant_unknown_quoted_attr_round_trips_and_validates_clean() {
    skip_unless_validator_available!();

    let dir = scratch_dir("origin-unknown-quoted-attr");

    let leaf = MediaPlaylist {
        version: 3,
        target_duration: 6,
        segments: vec![MediaSegment {
            uri: "seg0.ts".into(),
            duration: DecimalSeconds::new(6.0).unwrap(),
            ..Default::default()
        }],
        endlist: true,
        ..Default::default()
    };
    fs::write(dir.join("hi.m3u8"), leaf.to_m3u8().unwrap()).expect("write hi.m3u8");

    let master = MasterPlaylist {
        media: vec![],
        variants: vec![Variant {
            bandwidth: 2_560_000,
            average_bandwidth: None,
            frame_rate: None,
            codecs: Some("avc1.64001f,mp4a.40.2".into()),
            resolution: Some((1280, 720)),
            uri: "hi.m3u8".into(),
            audio: None,
            video: None,
            subtitles: None,
            closed_captions: None,
            extra_attrs: vec![(
                "X-CUSTOM-LABEL".to_string(),
                AttrValue::quoted("some value, with a comma").expect("known-good literal"),
            )],
            source_line: 0,
            source_attrs: vec![],
        }],
        ..Default::default()
    };
    let rendered = master.to_m3u8().unwrap();
    fs::write(dir.join("master.m3u8"), &rendered).expect("write master.m3u8");

    let stream_inf_line = rendered
        .lines()
        .find(|l| l.starts_with("#EXT-X-STREAM-INF:"))
        .expect("rendered output must contain a #EXT-X-STREAM-INF line");
    assert!(
        stream_inf_line.contains("X-CUSTOM-LABEL=\"some value, with a comma\""),
        "unknown quoted attribute must round-trip byte-exact, got:\n{stream_inf_line}"
    );

    let reparsed = MasterPlaylist::parse(&rendered, &test_harness::limits::hls())
        .expect("rendered output must re-parse");
    assert_eq!(
        reparsed.variants[0].extra_attrs,
        master.variants[0].extra_attrs
    );

    let findings = run_validator(&dir, "master.m3u8", true, 5);
    assert_zero_errors(&findings, "origin unknown quoted attribute");
    let quote_findings: Vec<&Finding> = findings
        .iter()
        .filter(|f| f.comment.contains("missing quotes"))
        .collect();
    assert!(
        quote_findings.is_empty(),
        "mediastreamvalidator reported missing-quotes finding(s) on an unknown \
         quoted attribute (issue #1045):\n{}",
        quote_findings
            .iter()
            .map(|f| f.to_string())
            .collect::<Vec<_>>()
            .join("\n"),
    );
}

/// I-frame-only trick-play rendition entries (`#EXT-X-I-FRAME-STREAM-INF`) in
/// a Multivariant Playlist. Structural coverage only (see the multivariant
/// case above for why).
#[test]
fn origin_iframe_variant_shape_validates_clean() {
    skip_unless_validator_available!();

    let dir = scratch_dir("origin-iframe");

    let iframe_playlist = MediaPlaylist {
        version: 4,
        target_duration: 6,
        iframes_only: true,
        segments: vec![MediaSegment {
            uri: "iframe0.ts".into(),
            duration: DecimalSeconds::new(6.0).unwrap(),
            byte_range: Some(broadcast_hls::SubRange {
                length: 4096,
                offset: Some(0),
            }),
            ..Default::default()
        }],
        endlist: true,
        ..Default::default()
    };
    fs::write(dir.join("iframe.m3u8"), iframe_playlist.to_m3u8().unwrap())
        .expect("write iframe.m3u8");

    let master = MasterPlaylist {
        media: vec![],
        variants: vec![Variant {
            bandwidth: 2_560_000,
            average_bandwidth: None,
            frame_rate: None,
            codecs: Some("avc1.64001f,mp4a.40.2".into()),
            resolution: Some((1280, 720)),
            uri: "hi.m3u8".into(),
            audio: None,
            video: None,
            subtitles: None,
            closed_captions: None,
            extra_attrs: vec![],
            source_line: 0,
            source_attrs: vec![],
        }],
        iframe_variants: vec![IFrameVariant {
            bandwidth: 150_000,
            average_bandwidth: None,
            codecs: Some("avc1.64001f".into()),
            resolution: Some((1280, 720)),
            uri: "iframe.m3u8".into(),
            extra_attrs: vec![],
            source_line: 0,
            source_attrs: vec![],
        }],
        ..Default::default()
    };
    let full_pl = MediaPlaylist {
        version: 3,
        target_duration: 6,
        segments: vec![MediaSegment {
            uri: "seg0.ts".into(),
            duration: DecimalSeconds::new(6.0).unwrap(),
            ..Default::default()
        }],
        endlist: true,
        ..Default::default()
    };
    fs::write(dir.join("hi.m3u8"), full_pl.to_m3u8().unwrap()).expect("write hi.m3u8");
    fs::write(dir.join("master.m3u8"), master.to_m3u8().unwrap()).expect("write master.m3u8");

    let findings = run_validator(&dir, "master.m3u8", true, 5);
    assert_zero_errors(&findings, "origin I-frame variant shape");
}

/// Low-Latency HLS (parts + `#EXT-X-SERVER-CONTROL`/`#EXT-X-PART-INF`) on a
/// VOD (ended) Media Playlist, so the validator doesn't block waiting for a
/// live reload. Structural coverage only (see the multivariant case above).
#[test]
fn origin_low_latency_shape_validates_clean() {
    skip_unless_validator_available!();

    let dir = scratch_dir("origin-ll-hls");

    let playlist = MediaPlaylist {
        version: 9,
        target_duration: 4,
        segments: vec![MediaSegment {
            uri: "seg0.ts".into(),
            duration: DecimalSeconds::new(4.0).unwrap(),
            parts: vec![
                PartSpec::new("seg0.0.m4s".into(), DecimalSeconds::new(1.0).unwrap())
                    .with_independent(true),
                PartSpec::new("seg0.1.m4s".into(), DecimalSeconds::new(1.0).unwrap()),
                PartSpec::new("seg0.2.m4s".into(), DecimalSeconds::new(1.0).unwrap()),
                PartSpec::new("seg0.3.m4s".into(), DecimalSeconds::new(1.0).unwrap()),
            ],
            ..Default::default()
        }],
        endlist: true,
        low_latency: Some(
            LowLatencyConfig::default()
                .with_part_target(DecimalSeconds::new(1.0).unwrap())
                .with_part_hold_back(DecimalSeconds::new(3.0).unwrap())
                .with_can_block_reload(true),
        ),
        ..Default::default()
    };
    fs::write(dir.join("out.m3u8"), playlist.to_m3u8().unwrap()).expect("write out.m3u8");

    let findings = run_validator(&dir, "out.m3u8", true, 5);
    assert_zero_errors_ignoring(&findings, "origin LL-HLS shape", |f| {
        // Issue #1595. Known mediastreamvalidator limitation, not a renderer defect:
        // verified (issue #870 calibration) that this fires unconditionally
        // whenever LL-HLS directives (`EXT-X-PART-INF`/`EXT-X-PART`) are
        // present, even standalone AND inside a real single-variant
        // Multivariant Playlist with no sibling Rendition at all. RFC
        // 8216bis's Low-Latency profile appendix explicitly permits zero
        // `EXT-X-RENDITION-REPORT` tags in that case: "...for each Media
        // Playlist (Rendition) in the Multivariant Playlist, EXCEPT for the
        // Media Playlist to which the EXT-X-RENDITION-REPORT tag is being
        // added" — with no OTHER Rendition, there is nothing left to except
        // from zero.
        f.comment == "No rendition reports in low-latency playlist"
    });
}

/// The validator's level-4 wording for a non-terminal part under 85% of the part target.
const PART_FLOOR_ADVISORY: &str =
    "#EXT-X-PART non-terminal partial segment duration must be at least 85% of PART-TARGET";

/// LL-HLS parts of video with B-frames (issue #4651). The validator measures a
/// part from its earliest presentation time, so a part cut between a frame and
/// the frames that present before it fails "Playlist vs partial segment
/// duration mismatch" (MUST-FIX) however its decode span adds up. Both sources
/// reorder: `avc-aac.mp4` is H.264 with default B-frames, `hevc-ac3.mp4` HEVC.
///
/// A playlist never states a duration the media does not have, so a part is
/// cut on a reorder-closed boundary even where none lies within 85 to 100% of
/// the part target. In `hevc-ac3.mp4` the second part of the second segment has
/// its closest boundary at 0.40 s of the 0.5 s target; it states 0.40 and the
/// validator rates the 85% floor at requirement level 4 (advisory), asserted
/// here for that source only. The stage reports the same part as a
/// `part-target-unfit` finding.
///
/// The one MUST-level finding left out is "No rendition reports in
/// low-latency playlist": the CLI writes a lone Media Playlist, and RFC
/// 8216bis's Rendition Report rule asks for a report for every Media Playlist
/// of a Multivariant Playlist other than the one carrying it
/// (`private/specs-verified/hls/ietf/rfc8216bis-low-latency.md` section 2.5),
/// so a single rendition owes none; the validator raises it at requirement
/// level 1 regardless (#1595).
#[test]
fn cli_ll_hls_of_b_frame_video_validates_clean() {
    skip_unless_validator_available!();

    for (source, floor_advisory) in [("avc-aac", false), ("hevc-ac3", true)] {
        let bytes = test_fixtures::read(&format!("mp4/cmaf-tools/src/{source}.mp4"));
        let out = run_bytes(
            &bytes,
            &Opts {
                format: OutputFormat::LlHls,
                segment_duration: 1,
                ..Opts::default()
            },
        )
        .expect("run_bytes MP4 -> LL-HLS");
        let (playlist, segments) = match out {
            Output::Manifest { text, segments } => (text, segments),
            _ => panic!("LL-HLS must produce a manifest + segments"),
        };

        let dir = scratch_dir(&format!("cli-ll-hls-{source}"));
        fs::write(dir.join("out.m3u8"), &playlist).expect("write playlist");
        for (name, bytes) in &segments {
            fs::write(dir.join(name), bytes).expect("write segment");
        }

        let findings = run_validator(&dir, "out.m3u8", false, 30);
        assert_zero_errors_ignoring(&findings, source, |f| {
            f.comment == "No rendition reports in low-latency playlist"
        });
        let advisories: Vec<&Finding> = findings
            .iter()
            .filter(|f| f.comment == PART_FLOOR_ADVISORY)
            .collect();
        assert_eq!(
            !advisories.is_empty(),
            floor_advisory,
            "{source}: the 85% floor advisory is expected for hevc-ac3 only"
        );
        assert!(
            advisories.iter().all(|f| f.level == 4),
            "{source}: the 85% floor is advisory (level 4)"
        );
    }
}

/// CENC/`cbcs`-encrypted CMAF (`#EXT-X-KEY` with the CENC `KEYFORMAT`).
/// Structural coverage only (see the multivariant case above).
#[test]
fn origin_encrypted_shape_validates_clean() {
    skip_unless_validator_available!();

    let dir = scratch_dir("origin-encrypted");

    let key_tag = cenc_ext_x_key(CencScheme::Cbcs, &[0xab; 16], "https://key.example/k")
        .expect("valid key_uri")
        .expect("cbcs always yields an EXT-X-KEY tag");

    let playlist = MediaPlaylist {
        version: 6,
        target_duration: 6,
        extra_tags: vec![key_tag],
        segments: vec![MediaSegment {
            uri: "seg0.m4s".into(),
            duration: DecimalSeconds::new(6.0).unwrap(),
            ..Default::default()
        }],
        endlist: true,
        ..Default::default()
    };
    fs::write(dir.join("out.m3u8"), playlist.to_m3u8().unwrap()).expect("write out.m3u8");

    let findings = run_validator(&dir, "out.m3u8", true, 5);
    assert_zero_errors(&findings, "origin encrypted (cbcs) shape");
}

/// A rendered SSAI Interstitial `EXT-X-DATERANGE` (Appendix D §D.2, issue
/// #929) — through `ssai_runtime::playlist::InterstitialDateRange::to_tag_line`
/// itself, not a hand-typed approximation of its output (issue #1140).
/// `#EXT-X-PROGRAM-DATE-TIME` is present (RFC 8216bis §4.4.5.1 requires at
/// least one wherever `EXT-X-DATERANGE` appears — r14-SSAI-W3 flagged its
/// absence as a separate, still-open gap in `ssai-runtime` itself).
#[test]
fn ssai_interstitial_daterange_validates_clean() {
    skip_unless_validator_available!();

    use ssai_runtime::decision::{AssetSource, RestrictMode};
    use ssai_runtime::playlist::InterstitialDateRange;

    let dir = scratch_dir("ssai-interstitial");

    let interstitial = InterstitialDateRange {
        id: "break-1".to_string(),
        start_date: "2026-08-09T19:25:10.000Z".to_string(),
        duration: Some(20.0),
        asset: AssetSource::Uri("https://ads.example.com/creative-123.m3u8".to_string()),
        resume_offset: Some(0.0),
        playout_limit: None,
        snap: Vec::new(),
        restrict: vec![RestrictMode::Skip, RestrictMode::Jump],
    };
    let tag_line = interstitial
        .to_tag_line()
        .expect("valid interstitial attributes");

    let playlist = MediaPlaylist {
        version: 7,
        target_duration: 6,
        extra_tags: vec![
            "#EXT-X-PROGRAM-DATE-TIME:2026-08-09T19:25:04.000Z".to_string(),
            tag_line,
        ],
        segments: vec![MediaSegment {
            uri: "main0.ts".into(),
            duration: DecimalSeconds::new(6.0).unwrap(),
            ..Default::default()
        }],
        endlist: true,
        ..Default::default()
    };
    fs::write(dir.join("out.m3u8"), playlist.to_m3u8().unwrap()).expect("write out.m3u8");

    let findings = run_validator(&dir, "out.m3u8", true, 5);
    assert_zero_errors_ignoring(&findings, "ssai interstitial DATERANGE", |f| {
        // A SHOULD-level recommendation (an `_HLS_interstitial_id` query
        // param on the asset URI), not a MUST-level conformance defect —
        // out of scope for `AssetSource::Uri`'s plain-URI model.
        f.comment.contains("_HLS_interstitial_id")
    });
}

/// A base `EXT-X-DATERANGE` (`broadcast_hls::DateRange`, the one model
/// `timed_metadata` maps SCTE-35 onto) carrying unknown client attributes —
/// a quoted-string (`X-COM-EXAMPLE-AD-ID`) and a hex one (`X-FOO`) — and
/// rendered via the tag's own `to_tag_line`, not a hand-typed approximation.
#[test]
fn daterange_with_unknown_attrs_validates_clean() {
    skip_unless_validator_available!();

    use broadcast_hls::{ClientAttrName, DateRange, Scte35Kind};

    let dir = scratch_dir("daterange-unknown-attrs");

    let mut daterange = DateRange::from_parts(
        "2002",
        None::<&str>,
        "2026-08-09T19:25:04.000Z",
        None,
        Some(DecimalSeconds::new(24.0).expect("24 s")),
        Some((Scte35Kind::Out, vec![0xFC, 0x30, 0x21])),
    )
    .expect("a valid DATERANGE");
    daterange
        .set_client_attr(
            ClientAttrName::new("X-COM-EXAMPLE-AD-ID").expect("a client name"),
            AttrValue::quoted("ad-42").unwrap(),
        )
        .expect("a quoted client attribute");
    daterange
        .set_client_attr_hex(ClientAttrName::new("X-FOO").expect("a client name"), "0x1A")
        .expect("a hex client attribute");
    let tag_line = daterange.to_tag_line().expect("valid DATERANGE attributes");

    let playlist = MediaPlaylist {
        version: 7,
        target_duration: 6,
        extra_tags: vec![
            "#EXT-X-PROGRAM-DATE-TIME:2026-08-09T19:25:04.000Z".to_string(),
            tag_line,
        ],
        segments: vec![MediaSegment {
            uri: "main0.ts".into(),
            duration: DecimalSeconds::new(6.0).unwrap(),
            ..Default::default()
        }],
        endlist: true,
        ..Default::default()
    };
    fs::write(dir.join("out.m3u8"), playlist.to_m3u8().unwrap()).expect("write out.m3u8");

    let findings = run_validator(&dir, "out.m3u8", true, 5);
    assert_zero_errors(&findings, "DATERANGE with unknown attributes");
}

/// Every edited master-playlist case from `hls_master_alternates.rs`, run
/// against Apple's validator. `msv_text` is a substring of an msv message
/// observed while calibrating this table; it is a *search key*, not a claim
/// about the tool: each run re-checks that the message is actually there, and
/// `None` asserts that no message related to the rule appears.
///
/// The fixture edit is repeated here (rather than importing the test's private
/// structs) so the oracle remains independent of our checker's test table.
/// If `hls_master_alternates.rs` gains a case, add its row here too.
type AlternateCase = (
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    Option<&'static str>,
    Option<&'static str>,
);
const MASTER_ALTERNATE_CASES: &[AlternateCase] = &[
    (
        "missing_type",
        "hls-media-missing-type",
        "TYPE=AUDIO,",
        "",
        Some("Missing mandatory media selection tags"),
        None,
    ),
    (
        "invalid_type",
        "hls-media-invalid-type",
        "TYPE=AUDIO",
        "TYPE=FOO",
        Some(
            "Unknown type FOO,GROUP-ID=\"aac\",NAME=\"English\",DEFAULT=YES,AUTOSELECT=YES,LANGUAGE=\"en\",UR",
        ),
        None,
    ),
    (
        "missing_group_id",
        "hls-media-missing-group-id",
        "GROUP-ID=\"aac\",",
        "",
        Some("Missing mandatory media selection tags"),
        None,
    ),
    (
        "missing_name",
        "hls-media-missing-name",
        "NAME=\"English\",",
        "",
        Some("Missing mandatory media selection tags"),
        None,
    ),
    (
        "default_without_autoselect",
        "hls-media-default-without-autoselect",
        "DEFAULT=YES,AUTOSELECT=YES",
        "DEFAULT=YES,AUTOSELECT=NO",
        Some("#EXT-X-MEDIA: DEFAULT=YES when AUTOSELECT=NO"),
        None,
    ),
    (
        "invalid_default_boolean",
        "hls-media-invalid-boolean",
        "DEFAULT=YES",
        "DEFAULT=MAYBE",
        Some("must be YES or NO"),
        None,
    ),
    (
        "invalid_autoselect_boolean",
        "hls-media-invalid-boolean",
        "AUTOSELECT=YES",
        "AUTOSELECT=MAYBE",
        Some("must be YES or NO"),
        None,
    ),
    (
        "forced_on_non_subtitles",
        "hls-media-forced-on-non-subtitles",
        "AUTOSELECT=YES,LANGUAGE=\"en\"",
        "AUTOSELECT=YES,FORCED=YES,LANGUAGE=\"en\"",
        None,
        Some("forced rendition"),
    ),
    (
        "invalid_other_instream_id",
        "hls-media-invalid-other-instream-id",
        "AUTOSELECT=YES,LANGUAGE=\"en\"",
        "AUTOSELECT=YES,INSTREAM-ID=\"bad/id\",LANGUAGE=\"en\"",
        Some("incorrect version number for feature"),
        None,
    ),
    (
        "invalid_language",
        "hls-media-invalid-language",
        "LANGUAGE=\"en\"",
        "LANGUAGE=\"not a language!\"",
        Some("Missing primary language subtag in language tag"),
        None,
    ),
    (
        "invalid_assoc_language",
        "hls-media-invalid-language",
        "LANGUAGE=\"en\"",
        "LANGUAGE=\"en\",ASSOC-LANGUAGE=\"not a language!\"",
        None,
        Some("language tag"),
    ),
    (
        "duplicate_name",
        "hls-media-duplicate-name",
        "NAME=\"Deutsch\",DEFAULT=NO,AUTOSELECT=YES,LANGUAGE=\"de\",URI=\"main/german-audio.m3u8\"",
        "NAME=\"Deutsch\",DEFAULT=NO,AUTOSELECT=YES,LANGUAGE=\"de\",URI=\"main/german-audio.m3u8\"\n#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aac\",NAME=\"Deutsch\",DEFAULT=NO,AUTOSELECT=YES,LANGUAGE=\"de\",URI=\"main/german-audio.m3u8\"",
        Some("#EXT-X-MEDIA: duplicate name (Deutsch) for rendition group \"aac\""),
        None,
    ),
    (
        "duplicate_default",
        "hls-media-duplicate-default",
        "NAME=\"Deutsch\",DEFAULT=NO,AUTOSELECT=YES,LANGUAGE=\"de\",URI=\"main/german-audio.m3u8\"",
        "NAME=\"Deutsch\",DEFAULT=NO,AUTOSELECT=YES,LANGUAGE=\"de\",URI=\"main/german-audio.m3u8\"\n#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aac\",NAME=\"Second\",DEFAULT=YES,AUTOSELECT=YES,LANGUAGE=\"de\",URI=\"main/german-audio.m3u8\"",
        Some("Autoselected languages SHOULD be distinct"),
        None,
    ),
    (
        "dangling_group",
        "hls-media-dangling-group",
        "AUDIO=\"aac\"",
        "AUDIO=\"missing\"",
        Some("Rendition group specified but EXT-X-MEDIA definition not found"),
        None,
    ),
    (
        "cc_none_mixed",
        "hls-media-cc-none-mixed",
        "BANDWIDTH=1280000,CODECS=\"...\",AUDIO=\"aac\"",
        "BANDWIDTH=1280000,CODECS=\"...\",AUDIO=\"aac\",CLOSED-CAPTIONS=NONE",
        None,
        Some("closed captions"),
    ),
    (
        "group_members_differ",
        "hls-media-group-members-differ",
        "#EXT-X-STREAM-INF:BANDWIDTH=1280000",
        "#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aac2\",LANGUAGE=\"en\",NAME=\"English\",DEFAULT=YES,AUTOSELECT=YES,URI=\"other.m3u8\"\n#EXT-X-STREAM-INF:BANDWIDTH=1280000",
        Some("Each Group of the same TYPE MUST have the same set of members"),
        None,
    ),
    (
        "missing_instream_id",
        "hls-media-missing-instream-id",
        "#EXT-X-STREAM-INF:BANDWIDTH=1280000",
        "#EXT-X-MEDIA:TYPE=CLOSED-CAPTIONS,GROUP-ID=\"cc\",LANGUAGE=\"en\",NAME=\"English\",DEFAULT=YES,AUTOSELECT=YES\n#EXT-X-STREAM-INF:BANDWIDTH=1280000",
        Some("Closed Caption INSTREAM-ID not specified"),
        None,
    ),
    (
        "invalid_instream_id",
        "hls-media-invalid-instream-id",
        "#EXT-X-STREAM-INF:BANDWIDTH=1280000",
        "#EXT-X-MEDIA:TYPE=CLOSED-CAPTIONS,GROUP-ID=\"cc\",LANGUAGE=\"en\",NAME=\"English\",DEFAULT=YES,AUTOSELECT=YES,INSTREAM-ID=\"CC5\"\n#EXT-X-STREAM-INF:BANDWIDTH=1280000",
        Some("Invalid Entry for INSTREAM-ID CC5"),
        None,
    ),
    (
        "invalid_service_instream_id",
        "hls-media-invalid-instream-id",
        "#EXT-X-STREAM-INF:BANDWIDTH=1280000",
        "#EXT-X-MEDIA:TYPE=CLOSED-CAPTIONS,GROUP-ID=\"cc\",LANGUAGE=\"en\",NAME=\"English\",DEFAULT=YES,AUTOSELECT=YES,INSTREAM-ID=\"SERVICE64\"\n#EXT-X-STREAM-INF:BANDWIDTH=1280000",
        Some("Invalid Entry for INSTREAM-ID SERVICE64"),
        None,
    ),
    (
        "closed_captions_uri",
        "hls-media-closed-captions-uri",
        "#EXT-X-STREAM-INF:BANDWIDTH=1280000",
        "#EXT-X-MEDIA:TYPE=CLOSED-CAPTIONS,GROUP-ID=\"cc\",LANGUAGE=\"en\",NAME=\"English\",DEFAULT=YES,AUTOSELECT=YES,INSTREAM-ID=\"CC1\",URI=\"cc.m3u8\"\n#EXT-X-STREAM-INF:BANDWIDTH=1280000",
        Some("URL specified for Closed Captions"),
        None,
    ),
    (
        "missing_language",
        "hls-media-missing-language",
        "#EXT-X-STREAM-INF:BANDWIDTH=1280000",
        "#EXT-X-MEDIA:TYPE=CLOSED-CAPTIONS,GROUP-ID=\"cc\",NAME=\"English\",DEFAULT=YES,AUTOSELECT=YES,INSTREAM-ID=\"CC1\"\n#EXT-X-STREAM-INF:BANDWIDTH=1280000",
        None,
        Some("language"),
    ),
    (
        "invalid_stable_rendition_id",
        "hls-media-invalid-stable-rendition-id",
        "#EXT-X-STREAM-INF:BANDWIDTH=1280000",
        "#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aac\",LANGUAGE=\"en\",NAME=\"English\",DEFAULT=NO,AUTOSELECT=NO,STABLE-RENDITION-ID=\"bad id\",URI=\"stable.m3u8\"\n#EXT-X-STREAM-INF:BANDWIDTH=1280000",
        Some("#EXT-X-MEDIA: duplicate name (English) for rendition group \"aac\""),
        None,
    ),
    (
        "bit_depth_on_non_audio",
        "hls-media-bit-depth-on-non-audio",
        "#EXT-X-STREAM-INF:BANDWIDTH=1280000",
        "#EXT-X-MEDIA:TYPE=VIDEO,GROUP-ID=\"vid\",LANGUAGE=\"en\",NAME=\"English\",DEFAULT=NO,AUTOSELECT=NO,BIT-DEPTH=16,URI=\"video.m3u8\"\n#EXT-X-STREAM-INF:BANDWIDTH=1280000",
        None,
        Some("bit depth"),
    ),
    (
        "sample_rate_on_non_audio",
        "hls-media-sample-rate-on-non-audio",
        "#EXT-X-STREAM-INF:BANDWIDTH=1280000",
        "#EXT-X-MEDIA:TYPE=VIDEO,GROUP-ID=\"vid\",LANGUAGE=\"en\",NAME=\"English\",DEFAULT=NO,AUTOSELECT=NO,SAMPLE-RATE=48000,URI=\"video.m3u8\"\n#EXT-X-STREAM-INF:BANDWIDTH=1280000",
        None,
        Some("sample rate"),
    ),
    (
        "instream_id_on_non_cc",
        "hls-media-instream-id-on-non-cc",
        "#EXT-X-STREAM-INF:BANDWIDTH=1280000",
        "#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aac\",LANGUAGE=\"en\",NAME=\"English\",DEFAULT=NO,AUTOSELECT=NO,INSTREAM-ID=\"CC1\",URI=\"other.m3u8\"\n#EXT-X-STREAM-INF:BANDWIDTH=1280000",
        Some("Audio instream ID requires version 13"),
        None,
    ),
    (
        "forced_not_autoselect",
        "hls-media-forced-not-autoselect",
        "#EXT-X-STREAM-INF:BANDWIDTH=1280000",
        "#EXT-X-MEDIA:TYPE=SUBTITLES,GROUP-ID=\"subs\",LANGUAGE=\"en\",NAME=\"Forced\",DEFAULT=NO,AUTOSELECT=NO,FORCED=YES,URI=\"forced.m3u8\"\n#EXT-X-STREAM-INF:BANDWIDTH=1280000",
        None,
        Some("forced rendition"),
    ),
    (
        "autoselect_not_distinct",
        "hls-media-autoselect-not-distinct",
        "#EXT-X-STREAM-INF:BANDWIDTH=1280000",
        "#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aac\",LANGUAGE=\"en\",NAME=\"Other\",DEFAULT=NO,AUTOSELECT=YES,URI=\"other.m3u8\"\n#EXT-X-STREAM-INF:BANDWIDTH=1280000",
        Some("Autoselected languages SHOULD be distinct"),
        None,
    ),
    (
        "iframe_dangling_group",
        "hls-media-dangling-group",
        "#EXT-X-STREAM-INF:BANDWIDTH=1280000",
        "#EXT-X-I-FRAME-STREAM-INF:BANDWIDTH=1280000,VIDEO=\"missing\",URI=\"iframe.m3u8\"\n#EXT-X-STREAM-INF:BANDWIDTH=1280000",
        Some("have video missing in STREAMINF"),
        None,
    ),
    (
        "accessibility_not_autoselect",
        "hls-media-accessibility-not-autoselect",
        "#EXT-X-STREAM-INF:BANDWIDTH=1280000",
        "#EXT-X-MEDIA:TYPE=SUBTITLES,GROUP-ID=\"subs\",LANGUAGE=\"en\",NAME=\"SDH\",DEFAULT=NO,AUTOSELECT=NO,URI=\"sdh.m3u8\",CHARACTERISTICS=\"public.accessibility.transcribes-spoken-dialog,public.accessibility.describes-music-and-sound\"\n#EXT-X-STREAM-INF:BANDWIDTH=1280000",
        None,
        Some("AUTOSELECT"),
    ),
    (
        "accessibility_characteristics",
        "hls-media-accessibility-characteristics",
        "#EXT-X-STREAM-INF:BANDWIDTH=1280000",
        "#EXT-X-MEDIA:TYPE=SUBTITLES,GROUP-ID=\"subs\",LANGUAGE=\"en\",NAME=\"SDH\",DEFAULT=NO,AUTOSELECT=YES,URI=\"sdh.m3u8\",CHARACTERISTICS=\"public.accessibility.transcribes-spoken-dialog\"\n#EXT-X-STREAM-INF:BANDWIDTH=1280000",
        None,
        Some("accessibility"),
    ),
];

#[test]
fn every_edited_alternate_rule_is_checked_against_mediastreamvalidator() {
    skip_unless_validator_available!();
    let fixture = test_fixtures::require(
        "hls/spec/9.6-multivariant-alternative-audio.m3u8",
        "alternate_rendition_oracle",
    )
    .expect("the RFC Multivariant fixture must be present in this lane");
    let base = fs::read_to_string(fixture).expect("read RFC Multivariant fixture");
    let dir = scratch_dir("edited-alternates-oracle");

    let mut detected = 0;
    for (name, rule, find, replace, msv_text, related_text) in MASTER_ALTERNATE_CASES {
        assert!(
            base.contains(find),
            "{name}: fixture changed; cannot apply its edit"
        );
        let edited = base.replacen(find, replace, 1);
        assert_ne!(edited, base, "{name}: edit did not change the fixture");
        let entry = format!("{name}.m3u8");
        fs::write(dir.join(&entry), &edited).expect("write edited Multivariant Playlist");

        let mut report = Report::with_cap(10_000);
        check_hls_playlist(&edited, &mut report, &test_harness::limits::hls());
        assert!(
            report.findings().iter().any(|f| f.rule_id == *rule),
            "{name}: our validator missed {rule}: {:?}",
            report.findings()
        );

        let findings = run_validator(&dir, &entry, true, 5);
        eprintln!("=== {name} (our rule {rule}) ===");
        for f in &findings {
            eprintln!("  {f}");
        }
        match msv_text {
            Some(text) => {
                detected += 1;
                let matching: Vec<&Finding> = findings
                    .iter()
                    .filter(|f| f.comment.contains(text))
                    .collect();
                assert!(
                    !matching.is_empty(),
                    "{name}: msv did not report {text:?} for the edit:\n{}",
                    findings
                        .iter()
                        .map(|f| f.to_string())
                        .collect::<Vec<_>>()
                        .join("\n")
                );
            }
            // Observed behavior: msv emits no message related to this rule
            // from the edited playlist text. The RFC clause remains our only
            // oracle here; the assertion below prevents that claim from going
            // stale if msv starts reporting the rule.
            None => {
                let related: Vec<&Finding> = findings
                    .iter()
                    .filter(|f| {
                        related_text.is_some_and(|t| {
                            f.comment
                                .to_ascii_lowercase()
                                .contains(&t.to_ascii_lowercase())
                                || f.detail.as_deref().is_some_and(|d| {
                                    d.to_ascii_lowercase().contains(&t.to_ascii_lowercase())
                                })
                        })
                    })
                    .collect();
                assert!(
                    related.is_empty(),
                    "{name}: msv unexpectedly reported a message related to {rule}:\n{}",
                    related
                        .iter()
                        .map(|f| f.to_string())
                        .collect::<Vec<_>>()
                        .join("\n")
                );
            }
        }
    }
    assert_eq!(
        detected,
        MASTER_ALTERNATE_CASES
            .iter()
            .filter(|c| c.4.is_some())
            .count(),
        "every expected msv detection must have been observed"
    );
}
