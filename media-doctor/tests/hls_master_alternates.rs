//! EXT-X-MEDIA alternate-rendition rules against a real RFC §9 Multivariant
//! Playlist (RFC 8216bis §4.4.6.1, §4.4.6.1.1, §4.4.6.2, §4.4.6.3 and Apple HLS
//! authoring items 4.5, 4.6, 5.11, 8.10).
//!
//! Every case edits the committed real fixture text in memory and goes
//! through the public `check_hls_playlist` API using the tolerant master read.

use media_doctor::{Report, check_hls_playlist};

const FIXTURE: &str = "hls/spec/9.6-multivariant-alternative-audio.m3u8";

struct Edit {
    name: &'static str,
    rule: &'static str,
    find: &'static str,
    replace: &'static str,
}

fn base() -> Option<String> {
    test_fixtures::require(FIXTURE, "hls_master_alternates")
        .map(|path| std::fs::read_to_string(path).expect("read real Multivariant fixture"))
}

fn report_for(text: &str) -> Report {
    let mut report = Report::with_cap(10_000);
    check_hls_playlist(text, &mut report, &test_harness::limits::hls());
    report
}

fn has(report: &Report, rule: &str) -> bool {
    report.findings().iter().any(|f| f.rule_id == rule)
}

fn assert_flags(name: &str, text: &str, rule: &str) {
    let report = report_for(text);
    assert!(
        has(&report, rule),
        "{name}: expected {rule}; got {:?}",
        report.findings()
    );
}

fn assert_no_parse_error(name: &str, text: &str) {
    let report = report_for(text);
    assert!(
        !has(&report, "hls-parse-error"),
        "{name}: tolerant read must emit specific findings only, got {:?}",
        report.findings()
    );
}

#[test]
fn unedited_spec_multivariant_playlist_has_no_alternate_findings() {
    let Some(original) = base() else { return };
    let report = report_for(&original);
    assert!(
        report.findings().is_empty(),
        "the RFC's own §9.6 example must be clean: {:?}",
        report.findings()
    );
}

/// The GROUP-ID "aac" is used by AUDIO and SUBTITLES members named English.
/// A group is (TYPE,GROUP-ID); this is legal and must yield no finding.
#[test]
fn same_group_id_with_different_type_and_name_is_clean() {
    let Some(original) = base() else { return };
    let marker = "#EXT-X-STREAM-INF:BANDWIDTH=1280000";
    assert!(original.contains(marker));
    let edited = original.replacen(
        marker,
        &format!("#EXT-X-MEDIA:TYPE=SUBTITLES,GROUP-ID=\"aac\",LANGUAGE=\"en\",NAME=\"English\",DEFAULT=NO,AUTOSELECT=NO,URI=\"english.vtt\"\n{marker}"),
        1,
    );
    let report = report_for(&edited);
    assert!(
        report
            .findings()
            .iter()
            .all(|f| !f.rule_id.starts_with("hls-media-")),
        "same GROUP-ID with different TYPE is not a violation: {:?}",
        report.findings()
    );
}

fn changes() -> Vec<Edit> {
    vec![
        Edit {
            name: "missing_type",
            rule: "hls-media-missing-type",
            find: "TYPE=AUDIO,",
            replace: "",
        },
        Edit {
            name: "invalid_type",
            rule: "hls-media-invalid-type",
            find: "TYPE=AUDIO",
            replace: "TYPE=FOO",
        },
        Edit {
            name: "missing_group_id",
            rule: "hls-media-missing-group-id",
            find: "GROUP-ID=\"aac\",",
            replace: "",
        },
        Edit {
            name: "missing_name",
            rule: "hls-media-missing-name",
            find: "NAME=\"English\",",
            replace: "",
        },
        Edit {
            name: "default_without_autoselect",
            rule: "hls-media-default-without-autoselect",
            find: "DEFAULT=YES,AUTOSELECT=YES",
            replace: "DEFAULT=YES,AUTOSELECT=NO",
        },
        Edit {
            name: "invalid_default_boolean",
            rule: "hls-media-invalid-boolean",
            find: "DEFAULT=YES",
            replace: "DEFAULT=MAYBE",
        },
        Edit {
            name: "invalid_autoselect_boolean",
            rule: "hls-media-invalid-boolean",
            find: "AUTOSELECT=YES",
            replace: "AUTOSELECT=MAYBE",
        },
        Edit {
            name: "forced_on_non_subtitles",
            rule: "hls-media-forced-on-non-subtitles",
            find: "AUTOSELECT=YES,LANGUAGE=\"en\"",
            replace: "AUTOSELECT=YES,FORCED=YES,LANGUAGE=\"en\"",
        },
        Edit {
            name: "invalid_other_instream_id",
            rule: "hls-media-invalid-other-instream-id",
            find: "AUTOSELECT=YES,LANGUAGE=\"en\"",
            replace: "AUTOSELECT=YES,INSTREAM-ID=\"bad/id\",LANGUAGE=\"en\"",
        },
        Edit {
            name: "invalid_language",
            rule: "hls-media-invalid-language",
            find: "LANGUAGE=\"en\"",
            replace: "LANGUAGE=\"not a language!\"",
        },
        Edit {
            name: "invalid_assoc_language",
            rule: "hls-media-invalid-language",
            find: "LANGUAGE=\"en\"",
            replace: "LANGUAGE=\"en\",ASSOC-LANGUAGE=\"not a language!\"",
        },
        Edit {
            name: "duplicate_name",
            rule: "hls-media-duplicate-name",
            find: "NAME=\"Deutsch\",DEFAULT=NO,AUTOSELECT=YES,LANGUAGE=\"de\",URI=\"main/german-audio.m3u8\"",
            replace: "NAME=\"Deutsch\",DEFAULT=NO,AUTOSELECT=YES,LANGUAGE=\"de\",URI=\"main/german-audio.m3u8\"\n#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aac\",NAME=\"Deutsch\",DEFAULT=NO,AUTOSELECT=YES,LANGUAGE=\"de\",URI=\"main/german-audio.m3u8\"",
        },
        Edit {
            name: "duplicate_default",
            rule: "hls-media-duplicate-default",
            find: "NAME=\"Deutsch\",DEFAULT=NO,AUTOSELECT=YES,LANGUAGE=\"de\",URI=\"main/german-audio.m3u8\"",
            replace: "NAME=\"Deutsch\",DEFAULT=NO,AUTOSELECT=YES,LANGUAGE=\"de\",URI=\"main/german-audio.m3u8\"\n#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aac\",NAME=\"Second\",DEFAULT=YES,AUTOSELECT=YES,LANGUAGE=\"de\",URI=\"main/german-audio.m3u8\"",
        },
        Edit {
            name: "dangling_group",
            rule: "hls-media-dangling-group",
            find: "AUDIO=\"aac\"",
            replace: "AUDIO=\"missing\"",
        },
        Edit {
            name: "cc_none_mixed",
            rule: "hls-media-cc-none-mixed",
            find: "BANDWIDTH=1280000,CODECS=\"...\",AUDIO=\"aac\"",
            replace: "BANDWIDTH=1280000,CODECS=\"...\",AUDIO=\"aac\",CLOSED-CAPTIONS=NONE",
        },
        Edit {
            name: "group_members_differ",
            rule: "hls-media-group-members-differ",
            find: "#EXT-X-STREAM-INF:BANDWIDTH=1280000",
            replace: "#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aac2\",LANGUAGE=\"en\",NAME=\"English\",DEFAULT=YES,AUTOSELECT=YES,URI=\"other.m3u8\"\n#EXT-X-STREAM-INF:BANDWIDTH=1280000",
        },
    ]
}

#[test]
fn each_edited_spec_multivariant_playlist_is_flagged() {
    for edit in changes() {
        let Some(original) = base() else { return };
        assert!(
            original.contains(edit.find),
            "fixture changed: {}",
            edit.name
        );
        let edited = original.replacen(edit.find, edit.replace, 1);
        assert_flags(edit.name, &edited, edit.rule);
        assert_no_parse_error(edit.name, &edited);
    }
}

struct Insert {
    name: &'static str,
    rule: &'static str,
    line: &'static str,
}

fn inserted_changes() -> Vec<Insert> {
    vec![
        Insert {
            name: "missing_instream_id",
            rule: "hls-media-missing-instream-id",
            line: "#EXT-X-MEDIA:TYPE=CLOSED-CAPTIONS,GROUP-ID=\"cc\",LANGUAGE=\"en\",NAME=\"English\",DEFAULT=YES,AUTOSELECT=YES",
        },
        Insert {
            name: "invalid_instream_id",
            rule: "hls-media-invalid-instream-id",
            line: "#EXT-X-MEDIA:TYPE=CLOSED-CAPTIONS,GROUP-ID=\"cc\",LANGUAGE=\"en\",NAME=\"English\",DEFAULT=YES,AUTOSELECT=YES,INSTREAM-ID=\"CC5\"",
        },
        Insert {
            name: "invalid_service_instream_id",
            rule: "hls-media-invalid-instream-id",
            line: "#EXT-X-MEDIA:TYPE=CLOSED-CAPTIONS,GROUP-ID=\"cc\",LANGUAGE=\"en\",NAME=\"English\",DEFAULT=YES,AUTOSELECT=YES,INSTREAM-ID=\"SERVICE64\"",
        },
        Insert {
            name: "closed_captions_uri",
            rule: "hls-media-closed-captions-uri",
            line: "#EXT-X-MEDIA:TYPE=CLOSED-CAPTIONS,GROUP-ID=\"cc\",LANGUAGE=\"en\",NAME=\"English\",DEFAULT=YES,AUTOSELECT=YES,INSTREAM-ID=\"CC1\",URI=\"cc.m3u8\"",
        },
        Insert {
            name: "missing_language",
            rule: "hls-media-missing-language",
            line: "#EXT-X-MEDIA:TYPE=CLOSED-CAPTIONS,GROUP-ID=\"cc\",NAME=\"English\",DEFAULT=YES,AUTOSELECT=YES,INSTREAM-ID=\"CC1\"",
        },
        Insert {
            name: "invalid_stable_rendition_id",
            rule: "hls-media-invalid-stable-rendition-id",
            line: "#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aac\",LANGUAGE=\"en\",NAME=\"Stable\",DEFAULT=NO,AUTOSELECT=NO,STABLE-RENDITION-ID=\"bad id\",URI=\"stable.m3u8\"",
        },
        Insert {
            name: "bit_depth_on_non_audio",
            rule: "hls-media-bit-depth-on-non-audio",
            line: "#EXT-X-MEDIA:TYPE=VIDEO,GROUP-ID=\"vid\",LANGUAGE=\"en\",NAME=\"English\",DEFAULT=NO,AUTOSELECT=NO,BIT-DEPTH=16,URI=\"video.m3u8\"",
        },
        Insert {
            name: "sample_rate_on_non_audio",
            rule: "hls-media-sample-rate-on-non-audio",
            line: "#EXT-X-MEDIA:TYPE=VIDEO,GROUP-ID=\"vid\",LANGUAGE=\"en\",NAME=\"English\",DEFAULT=NO,AUTOSELECT=NO,SAMPLE-RATE=48000,URI=\"video.m3u8\"",
        },
        Insert {
            name: "forced_not_autoselect",
            rule: "hls-media-forced-not-autoselect",
            line: "#EXT-X-MEDIA:TYPE=SUBTITLES,GROUP-ID=\"subs\",LANGUAGE=\"en\",NAME=\"Forced\",DEFAULT=NO,AUTOSELECT=NO,FORCED=YES,URI=\"forced.m3u8\"",
        },
        Insert {
            name: "autoselect_not_distinct",
            rule: "hls-media-autoselect-not-distinct",
            line: "#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aac\",LANGUAGE=\"en\",NAME=\"Other\",DEFAULT=NO,AUTOSELECT=YES,URI=\"other.m3u8\"",
        },
        Insert {
            name: "iframe_dangling_group",
            rule: "hls-media-dangling-group",
            line: "#EXT-X-I-FRAME-STREAM-INF:BANDWIDTH=1280000,VIDEO=\"missing\",URI=\"iframe.m3u8\"",
        },
    ]
}

#[test]
fn each_inserted_alternate_violation_is_flagged() {
    let marker = "#EXT-X-STREAM-INF:BANDWIDTH=1280000";
    for edit in inserted_changes() {
        let Some(original) = base() else { return };
        assert!(original.contains(marker), "fixture changed: {}", edit.name);
        let edited = original.replacen(marker, &format!("{}\n{marker}", edit.line), 1);
        assert_flags(edit.name, &edited, edit.rule);
        assert_no_parse_error(edit.name, &edited);
    }
}

/// Apple items 4.5/4.6 need their own fixture edits: they are checked
/// against a SUBTITLES rendition with the required characteristics.
#[test]
fn apple_subtitle_rules_are_flagged() {
    let Some(original) = base() else { return };
    let marker = "#EXT-X-STREAM-INF:BANDWIDTH=1280000";
    let cases = [
        (
            "accessibility_not_autoselect",
            "hls-media-accessibility-not-autoselect",
            "#EXT-X-MEDIA:TYPE=SUBTITLES,GROUP-ID=\"subs\",LANGUAGE=\"en\",NAME=\"SDH\",DEFAULT=NO,AUTOSELECT=NO,URI=\"sdh.m3u8\",CHARACTERISTICS=\"public.accessibility.transcribes-spoken-dialog,public.accessibility.describes-music-and-sound\"",
        ),
        (
            "accessibility_characteristics",
            "hls-media-accessibility-characteristics",
            "#EXT-X-MEDIA:TYPE=SUBTITLES,GROUP-ID=\"subs\",LANGUAGE=\"en\",NAME=\"SDH\",DEFAULT=NO,AUTOSELECT=YES,URI=\"sdh.m3u8\",CHARACTERISTICS=\"public.accessibility.transcribes-spoken-dialog\"",
        ),
    ];
    for (name, rule, line) in cases {
        let edited = original.replacen(marker, &format!("{line}\n{marker}"), 1);
        assert_flags(name, &edited, rule);
        assert_no_parse_error(name, &edited);
    }
}

/// Absent AUTOSELECT is NO; DEFAULT=YES alone must not infer AUTOSELECT=YES.
#[test]
fn absent_autoselect_is_not_inferred_yes() {
    let Some(base_text) = base() else { return };
    let edited = base_text.replace("DEFAULT=YES,AUTOSELECT=YES", "DEFAULT=YES");
    let report = report_for(&edited);
    assert!(
        !has(&report, "hls-media-forced-not-autoselect"),
        "absent AUTOSELECT must be NO: {:?}",
        report.findings()
    );
    assert!(
        report
            .findings()
            .iter()
            .all(|f| f.rule_id != "hls-media-autoselect-not-distinct"),
        "DEFAULT=YES must not make a rendition AUTOSELECT=YES: {:?}",
        report.findings()
    );
    // DEFAULT=YES with explicit AUTOSELECT=NO is still a violation.
    assert_flags(
        "explicit_no",
        &base()
            .expect("real Multivariant fixture")
            .replace("AUTOSELECT=YES", "AUTOSELECT=NO"),
        "hls-media-default-without-autoselect",
    );
}

/// A quoted CLOSED-CAPTIONS="NONE" is a group named NONE, not the
/// enumerated value. The fixture declares no such group, so the quoted
/// form is a dangling group reference.
#[test]
fn quoted_cc_none_is_a_group_reference() {
    let Some(base_text) = base() else { return };
    let edited = base_text.replace(
        "BANDWIDTH=1280000,CODECS=\"...\",AUDIO=\"aac\"",
        "BANDWIDTH=1280000,CODECS=\"...\",AUDIO=\"aac\",CLOSED-CAPTIONS=\"NONE\"",
    );
    assert_flags("quoted_none", &edited, "hls-media-dangling-group");
}

#[test]
fn findings_use_source_lines_not_media_sequence_numbers() {
    // The inserted invalid rendition is the second line of the playlist.
    let marker = "#EXT-X-STREAM-INF:BANDWIDTH=1280000";
    let line = "#EXT-X-MEDIA:TYPE=CLOSED-CAPTIONS,GROUP-ID=\"cc\",LANGUAGE=\"en\",NAME=\"English\",DEFAULT=YES,AUTOSELECT=YES";
    let Some(base_text) = base() else { return };
    let edited = base_text.replacen(marker, &format!("{line}\n{marker}"), 1);
    let expected = edited.lines().position(|l| l == line).unwrap() + 1;
    let report = report_for(&edited);
    let finding = report
        .findings()
        .iter()
        .find(|f| f.rule_id == "hls-media-missing-instream-id")
        .expect("missing instream-id finding");
    assert_eq!(
        finding.location.packet, expected,
        "finding must point at the EXT-X-MEDIA source line: {finding:?}"
    );
}

/// Same member sets in two same-TYPE groups, but one corresponding member
/// carries a different non-exempt attribute (§4.4.6.1.1).
#[test]
fn corresponding_members_must_have_identical_attributes() {
    let Some(base_text) = base() else { return };
    let edited = base_text.replace(
        "#EXT-X-STREAM-INF:BANDWIDTH=1280000",
        concat!(
            "#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aac2\",NAME=\"English\",DEFAULT=YES,",
            "AUTOSELECT=YES,LANGUAGE=\"fr\",URI=\"other.m3u8\"\n",
            "#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aac2\",NAME=\"Deutsch\",DEFAULT=NO,",
            "AUTOSELECT=YES,LANGUAGE=\"de\",URI=\"other.m3u8\"\n",
            "#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aac2\",NAME=\"Commentary\",DEFAULT=NO,",
            "AUTOSELECT=NO,LANGUAGE=\"en\",URI=\"other.m3u8\"\n",
            "#EXT-X-STREAM-INF:BANDWIDTH=1280000"
        ),
    );
    assert_flags(
        "member_attributes_differ",
        &edited,
        "hls-media-group-members-differ",
    );
    assert_no_parse_error("member_attributes_differ", &edited);
}

/// BCP 47 private-use and grandfathered tags are accepted.
#[test]
fn private_use_and_grandfathered_languages_are_valid() {
    let Some(base_text) = base() else { return };
    let edited = base_text
        .replace("LANGUAGE=\"en\"", "LANGUAGE=\"x-private\"")
        .replace("LANGUAGE=\"de\"", "LANGUAGE=\"i-klingon\"");
    let report = report_for(&edited);
    assert!(
        !has(&report, "hls-media-invalid-language"),
        "x-... and i-... tags are valid BCP 47: {:?}",
        report.findings()
    );
}

/// A strict parse failure with a successful tolerant read emits only the
/// specific findings; a failure of both emits hls-parse-error.
#[test]
fn parse_error_emission_is_not_duplicated() {
    let Some(base_text) = base() else { return };
    let edited = base_text.replace("DEFAULT=YES,AUTOSELECT=YES", "DEFAULT=YES,AUTOSELECT=NO");
    let report = report_for(&edited);
    assert!(has(&report, "hls-media-default-without-autoselect"));
    assert!(
        !has(&report, "hls-parse-error"),
        "tolerant success must not also emit a parse error: {:?}",
        report.findings()
    );

    // A STREAM-INF with no following URI line is unreadable in both modes.
    let Some(base_text) = base() else { return };
    let broken = base_text.replace("low/video-only.m3u8\n", "");
    let report = report_for(&broken);
    assert!(
        has(&report, "hls-parse-error"),
        "unreadable attribute list must report a parse error: {:?}",
        report.findings()
    );
}

fn spec_fixture(name: &str) -> Option<String> {
    test_fixtures::require(&format!("hls/spec/{name}"), "hls_master_alternates")
        .map(|path| std::fs::read_to_string(path).expect("read real spec fixture"))
}

// Regression for false `hls-media-group-members-differ` findings: the RFC's
// own §9.7 example has three same-TYPE video groups with different members.
#[test]
fn unedited_spec_9_7_multiple_video_groups_are_clean() {
    let Some(text) = spec_fixture("9.7-multivariant-alternative-video.m3u8") else {
        return;
    };
    let report = report_for(&text);
    assert!(
        report.findings().is_empty(),
        "the RFC's own §9.7 example must be clean: {:?}",
        report.findings()
    );
}

#[test]
fn two_audio_groups_with_the_same_members_are_clean() {
    let Some(base_text) = base() else { return };
    let text = base_text
        .replace("GROUP-ID=\"aac\"", "GROUP-ID=\"aac-lo\"")
        .replace(
            "#EXT-X-STREAM-INF:BANDWIDTH=1280000,CODECS=\"...\",AUDIO=\"aac-lo\"",
            "#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aac-hi\",NAME=\"English\",DEFAULT=NO,AUTOSELECT=YES,LANGUAGE=\"en\",URI=\"main/english-audio-hi.m3u8\"\n#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aac-hi\",NAME=\"Deutsch\",DEFAULT=NO,AUTOSELECT=YES,LANGUAGE=\"de\",URI=\"main/german-audio-hi.m3u8\"\n#EXT-X-STREAM-INF:BANDWIDTH=1280000,CODECS=\"...\",AUDIO=\"aac-lo\"",
        )
        .replace("AUDIO=\"aac\"", "AUDIO=\"aac-lo\"");
    let report = report_for(&text);
    assert!(
        report.findings().is_empty(),
        "aac-lo/aac-hi groups have the same members: {:?}",
        report.findings()
    );
}

#[test]
fn non_closed_caption_instream_id_is_allowed() {
    let Some(base_text) = base() else { return };
    let text = base_text.replace(
        "TYPE=AUDIO,GROUP-ID=\"aac\",NAME=\"English\"",
        "TYPE=AUDIO,GROUP-ID=\"aac\",NAME=\"English\",INSTREAM-ID=\"1\"",
    );
    assert_ne!(text, base().expect("real Multivariant fixture"));
    let report = report_for(&text);
    assert!(
        report.findings().is_empty(),
        "RFC 8216bis allows INSTREAM-ID on AUDIO: {:?}",
        report.findings()
    );
}

/// A strict failure with no rule of its own stays visible even when the
/// tolerant read emitted unrelated findings (issue #4878 round 2).
#[test]
fn uncovered_strict_parse_errors_survive_other_findings() {
    // Put the unrelated finding *after* the malformed variant: strict parse
    // stops at the first error, so an earlier strict failure would be the
    // only one it could report.
    let Some(base_text) = base() else { return };
    let with_other_finding = base_text.replacen("AUDIO=\"aac\"", "AUDIO=\"missing\"", 4);
    assert_ne!(with_other_finding, base_text);

    let cases = [
        (
            "bad bandwidth",
            with_other_finding.replace(
                "#EXT-X-STREAM-INF:BANDWIDTH=1280000",
                "#EXT-X-STREAM-INF:BANDWIDTH=bad",
            ),
        ),
        (
            "bad resolution",
            with_other_finding.replace(
                "#EXT-X-STREAM-INF:BANDWIDTH=1280000",
                "#EXT-X-STREAM-INF:BANDWIDTH=1280000,RESOLUTION=wide",
            ),
        ),
        (
            "bad frame rate",
            with_other_finding.replace(
                "#EXT-X-STREAM-INF:BANDWIDTH=1280000",
                "#EXT-X-STREAM-INF:BANDWIDTH=1280000,FRAME-RATE=fast",
            ),
        ),
        (
            "I-frame variant without URI",
            format!("#EXT-X-I-FRAME-STREAM-INF:BANDWIDTH=1280000\n{with_other_finding}"),
        ),
    ];
    for (name, text) in cases {
        let report = report_for(&text);
        assert!(
            has(&report, "hls-media-dangling-group"),
            "{name}: expected the unrelated finding: {:?}",
            report.findings()
        );
        assert!(
            has(&report, "hls-parse-error"),
            "{name}: uncovered strict failure was hidden: {:?}",
            report.findings()
        );
    }
}

/// A typed `EXT-X-MEDIA` failure is recognised from the error variant and
/// kind, not from substrings of the parser's message (issue #4878 round 3).
#[test]
fn strict_media_violations_are_reported_with_typed_kinds() {
    let cases: &[(&str, &str, &str, &str)] = &[
        ("missing_type", "TYPE=AUDIO,", "", "missing_type"),
        ("invalid_type", "TYPE=AUDIO", "TYPE=BOGUS", "invalid_type"),
        ("missing_name", "NAME=\"English\",", "", "missing_name"),
        (
            "default_autoselect",
            "DEFAULT=YES,AUTOSELECT=YES",
            "DEFAULT=YES,AUTOSELECT=NO",
            "default_autoselect",
        ),
        (
            "forced",
            "AUTOSELECT=YES,LANGUAGE=\"en\"",
            "AUTOSELECT=YES,FORCED=YES,LANGUAGE=\"en\"",
            "forced",
        ),
    ];
    for (name, find, replace, expected_kind) in cases {
        let Some(base_text) = base() else { return };
        let text = base_text.replacen(find, replace, 1);
        assert_ne!(text, base_text, "{name}: fixture edit did not apply");
        let strict = match broadcast_hls::MasterPlaylist::parse(&text, &test_harness::limits::hls())
        {
            Err(err) => err,
            Ok(_) => panic!("{name}: expected a strict failure"),
        };
        assert!(
            matches!(
                &strict,
                broadcast_hls::Error::MasterAttributeViolation { .. }
            ),
            "{name}: expected a typed master-attribute error, got {strict:?}"
        );
        assert_eq!(
            strict.master_attribute_violation_kind(),
            Some(match *expected_kind {
                "missing_type" => broadcast_hls::MasterAttributeViolationKind::MissingType,
                "invalid_type" => broadcast_hls::MasterAttributeViolationKind::InvalidType,
                "missing_name" => broadcast_hls::MasterAttributeViolationKind::MissingName,
                "default_autoselect" => {
                    broadcast_hls::MasterAttributeViolationKind::DefaultAutoselect
                }
                "forced" => broadcast_hls::MasterAttributeViolationKind::Forced,
                other => panic!("unexpected kind label {other}"),
            }),
            "{name}: unexpected violation kind"
        );
        let report = report_for(&text);
        assert!(
            !has(&report, "hls-parse-error"),
            "{name}: covered typed failure was duplicated: {:?}",
            report.findings()
        );
    }
}

/// An uncovered strict failure stays visible as `hls-parse-error` even when
/// the tolerant read also emitted unrelated findings (issue #4878 round 3).
#[test]
fn typed_violation_does_not_hide_uncovered_parse_error() {
    let Some(base_text) = base() else { return };
    let text = base_text
        .replacen("AUDIO=\"aac\"", "AUDIO=\"missing\"", 4)
        .replace(
            "#EXT-X-STREAM-INF:BANDWIDTH=1280000",
            "#EXT-X-STREAM-INF:BANDWIDTH=bad",
        );
    let strict = broadcast_hls::MasterPlaylist::parse(&text, &test_harness::limits::hls())
        .expect_err("bad BANDWIDTH must fail strict parse");
    assert!(
        matches!(strict, broadcast_hls::Error::HlsParse { .. }),
        "uncovered failure must remain a generic parse error, got {strict:?}"
    );
    let report = report_for(&text);
    assert!(
        has(&report, "hls-media-dangling-group"),
        "unrelated finding must still be emitted: {:?}",
        report.findings()
    );
    assert!(
        has(&report, "hls-parse-error"),
        "uncovered parse error was hidden: {:?}",
        report.findings()
    );
}

/// A strict LANGUAGE failure is covered only by a finding on the same
/// `#EXT-X-MEDIA` line. Both this line's invalid-language finding and the
/// other rendition's missing-language finding must survive (issue #4878
/// round 4).
#[test]
fn same_line_language_finding_covers_strict_failure() {
    let marker = "#EXT-X-STREAM-INF:BANDWIDTH=1280000";
    let Some(original) = base() else { return };
    let before = original.find(marker).expect("variant marker");
    let line_a = original[..before].lines().count() + 1;
    let line_b = line_a + 1;
    let text = original.replacen(
        marker,
        &format!(
            "#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"probe-a\",NAME=\"NoLang\",DEFAULT=NO,AUTOSELECT=NO,URI=\"nolang.m3u8\"\n#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"probe-b\",NAME=\"BadLang\",DEFAULT=NO,AUTOSELECT=NO,LANGUAGE=\"en\rn\",URI=\"badlang.m3u8\"\n{marker}"
        ),
        1,
    );
    let strict = broadcast_hls::MasterPlaylist::parse(&text, &test_harness::limits::hls())
        .expect_err("embedded CR in LANGUAGE must fail strict parse");
    assert_eq!(
        strict.master_attribute_violation_kind(),
        Some(broadcast_hls::MasterAttributeViolationKind::Language),
        "unexpected strict failure: {strict:?}"
    );
    let report = report_for(&text);
    let at = |rule: &str| -> Vec<usize> {
        report
            .findings()
            .iter()
            .filter(|f| f.rule_id == rule)
            .map(|f| f.location.packet)
            .collect()
    };
    assert!(
        at("hls-media-missing-language").contains(&line_a),
        "line {line_a} must still report its missing LANGUAGE: {:?}",
        report.findings()
    );
    assert!(
        at("hls-media-invalid-language").contains(&line_b),
        "line {line_b} must report its invalid LANGUAGE: {:?}",
        report.findings()
    );
    assert!(
        !at("hls-parse-error").contains(&line_b),
        "the line-{line_b} strict failure is covered by its own same-line finding: {:?}",
        report.findings()
    );
}

/// A finding for an unrelated rendition must not cover a strict
/// `EXT-X-MEDIA` failure with no validator rule on its own line: the
/// typed violation's line number decides coverage (issue #4878 round 4).
#[test]
fn unrelated_missing_language_does_not_cover_a_different_media_line() {
    let marker = "#EXT-X-STREAM-INF:BANDWIDTH=1280000";
    let Some(original) = base() else { return };
    let before = original.find(marker).expect("variant marker");
    let line_a = original[..before].lines().count() + 1;
    let line_b = line_a + 1;
    let text = original.replacen(
        marker,
        &format!(
            "#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"probe-a\",NAME=\"NoLang\",DEFAULT=NO,AUTOSELECT=NO,URI=\"nolang.m3u8\"\n#EXT-X-MEDIA:TYPE=VIDEO,GROUP-ID=\"probe-b\",NAME=\"BadChannels\",DEFAULT=NO,AUTOSELECT=NO,CHANNELS=2,URI=\"bad.m3u8\"\n{marker}"
        ),
        1,
    );
    let strict = broadcast_hls::MasterPlaylist::parse(&text, &test_harness::limits::hls())
        .expect_err("CHANNELS on a VIDEO rendition must fail strict parse");
    let broadcast_hls::Error::MasterAttributeViolation { line_no, .. } = &strict else {
        panic!("expected a typed master-attribute error, got {strict:?}");
    };
    assert_eq!(*line_no, line_b, "strict failure must name its own line");
    assert_eq!(
        strict.master_attribute_violation_kind(),
        Some(broadcast_hls::MasterAttributeViolationKind::Channels),
        "unexpected strict failure: {strict:?}"
    );
    let report = report_for(&text);
    let at = |rule: &str| -> Vec<usize> {
        report
            .findings()
            .iter()
            .filter(|f| f.rule_id == rule)
            .map(|f| f.location.packet)
            .collect()
    };
    assert!(
        at("hls-media-missing-language").contains(&line_a),
        "line {line_a} must still report missing LANGUAGE: {:?}",
        report.findings()
    );
    assert!(
        at("hls-parse-error").contains(&line_b),
        "line {line_a}'s finding must not hide line {line_b}'s strict failure: {:?}",
        report.findings()
    );
}
