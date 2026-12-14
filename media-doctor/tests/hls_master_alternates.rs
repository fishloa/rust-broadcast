//! EXT-X-MEDIA alternate-rendition rules against a real RFC §9 Multivariant
//! Playlist (RFC 8216bis §4.4.6.1, §4.4.6.1.1, §4.4.6.2 and Apple HLS
//! authoring items 4.4–4.7, 5.11, 8.10).

use media_doctor::{Report, check_hls_playlist};

const FIXTURE: &str = "hls/spec/9.6-multivariant-alternative-audio.m3u8";

struct Edit {
    name: &'static str,
    rule: &'static str,
    find: &'static str,
    replace: &'static str,
}

fn base() -> String {
    let path = test_fixtures::require(FIXTURE, "hls_master_alternates")
        .unwrap_or_else(|| panic!("missing real Multivariant fixture {FIXTURE}"));
    std::fs::read_to_string(path).expect("read real Multivariant fixture")
}

fn report_for(text: &str) -> Report {
    let mut report = Report::with_cap(10_000);
    check_hls_playlist(text, &mut report, &test_harness::limits::hls());
    report
}

#[test]
fn unedited_spec_multivariant_playlist_has_no_alternate_findings() {
    let report = report_for(&base());
    assert!(
        report.findings().is_empty(),
        "the RFC's own §9.6 example must be clean: {:?}",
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
            name: "forced_on_non_subtitles",
            rule: "hls-media-forced-on-non-subtitles",
            find: "DEFAULT=YES,AUTOSELECT=YES",
            replace: "DEFAULT=YES,AUTOSELECT=YES,FORCED=YES",
        },
        Edit {
            name: "invalid_other_instream_id",
            rule: "hls-media-invalid-other-instream-id",
            find: "DEFAULT=YES,AUTOSELECT=YES",
            replace: "DEFAULT=YES,AUTOSELECT=YES,INSTREAM-ID=\"bad/id\"",
        },
        Edit {
            name: "invalid_language",
            rule: "hls-media-invalid-language",
            find: "LANGUAGE=\"en\"",
            replace: "LANGUAGE=\"not a language!\"",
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
        let original = base();
        assert!(
            original.contains(edit.find),
            "fixture changed: {}",
            edit.name
        );
        let edited = original.replacen(edit.find, edit.replace, 1);
        let report = report_for(&edited);
        assert!(
            report.findings().iter().any(|f| f.rule_id == edit.rule),
            "{}: expected {}; got {:?}",
            edit.name,
            edit.rule,
            report.findings()
        );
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
            name: "accessibility_not_autoselect",
            rule: "hls-media-accessibility-not-autoselect",
            line: "#EXT-X-MEDIA:TYPE=SUBTITLES,GROUP-ID=\"subs\",LANGUAGE=\"en\",NAME=\"SDH\",DEFAULT=NO,AUTOSELECT=NO,URI=\"sdh.m3u8\",CHARACTERISTICS=\"public.accessibility.transcribes-spoken-dialog,public.accessibility.describes-music-and-sound\"",
        },
        Insert {
            name: "accessibility_characteristics",
            rule: "hls-media-accessibility-characteristics",
            line: "#EXT-X-MEDIA:TYPE=SUBTITLES,GROUP-ID=\"subs\",LANGUAGE=\"en\",NAME=\"SDH\",DEFAULT=NO,AUTOSELECT=YES,URI=\"sdh.m3u8\",CHARACTERISTICS=\"public.accessibility.transcribes-spoken-dialog\"",
        },
        Insert {
            name: "forced_not_autoselect",
            rule: "hls-media-forced-not-autoselect",
            line: "#EXT-X-MEDIA:TYPE=SUBTITLES,GROUP-ID=\"subs\",LANGUAGE=\"en\",NAME=\"Forced\",DEFAULT=NO,AUTOSELECT=NO,FORCED=YES,URI=\"forced.m3u8\"",
        },
        Insert {
            name: "group_type_mismatch",
            rule: "hls-media-group-type-mismatch",
            line: "#EXT-X-MEDIA:TYPE=VIDEO,GROUP-ID=\"aac\",LANGUAGE=\"en\",NAME=\"Angle\",DEFAULT=NO,URI=\"angle.m3u8\"",
        },
        Insert {
            name: "autoselect_not_distinct",
            rule: "hls-media-autoselect-not-distinct",
            line: "#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aac\",LANGUAGE=\"en\",NAME=\"Duplicate\",DEFAULT=NO,AUTOSELECT=YES,URI=\"other.m3u8\"",
        },
    ]
}

#[test]
fn each_inserted_alternate_violation_is_flagged() {
    let marker = "#EXT-X-STREAM-INF:BANDWIDTH=1280000";
    for edit in inserted_changes() {
        let original = base();
        assert!(original.contains(marker), "fixture changed: {}", edit.name);
        let edited = original.replacen(marker, &format!("{}\n{marker}", edit.line), 1);
        let report = report_for(&edited);
        assert!(
            report.findings().iter().any(|f| f.rule_id == edit.rule),
            "{}: expected {}; got {:?}",
            edit.name,
            edit.rule,
            report.findings()
        );
    }
}
