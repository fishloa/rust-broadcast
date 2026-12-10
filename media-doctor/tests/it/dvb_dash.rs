//! DVB-DASH profile rules (ETSI TS 103 285 V1.4.1 clause 4) on real MPDs.
//!
//! No negative DVB-DASH MPD exists in any public or private corpus
//! (`private/fixtures/dash/dvb/PROVENANCE.md`), so every negative case here is
//! a real DVB-DASH MPD with one edit that breaks one clause 4 rule. Each case
//! asserts the unedited MPD does not earn the finding and the edited one does,
//! with the rule's severity, so removing or loosening a check fails its case.
//! `xmllint --schema` against the ISO/IEC 23009-1 ed6 schema is the oracle for
//! whether an edit is a schema violation: a schema-valid edit shows the rule is
//! one the schema cannot catch, and a schema-invalid one must be reported by
//! both tools.
#![cfg(feature = "std")]

use std::collections::BTreeMap;

use media_doctor::{DvbDashRule, Report, Severity, check_dash_mpd};

const LIVESIM: &str = "dash/dvb/livesim-content-testpic_2s-Manifest_dvb.mpd";
const LIVESIM2: &str = "dash/dvb/livesim2-live-testpic_2s-Manifest_dvb.mpd";
const G20: &str = "dash/dvb/iso-ed6-example_G20-dvb-dash-2014.mpd";
const PARSE_ERROR: &str = "dash-parse-error";
const DVB_PREFIX: &str = "dvb-dash-";
const VIDEO_SET: &str = r#"<AdaptationSet contentType="video""#;
const AUDIO_SET: &str = r#"<AdaptationSet contentType="audio""#;
const SET_END: &str = "</AdaptationSet>";
const LIVESIM_VIDEO_REP: &str = r#"<Representation id="V300" codecs="avc1.64001e" bandwidth="300000" width="640" height="360" frameRate="60/2" sar="1:1"/>"#;
const LIVESIM2_VIDEO_REP: &str = r#"<Representation id="V300" bandwidth="300000" width="640" height="360" sar="1:1" frameRate="60/2" codecs="avc1.64001e"></Representation>"#;
const MPD_BYTES: usize = 256 * 1024;
const PERIODS: usize = 64;
const SETS: usize = 16;
const REPRESENTATIONS: usize = 16;
const SEGMENT_BASE: &str =
    r#"<SegmentBase indexRange="800-1999"><Initialization range="0-799"/></SegmentBase>"#;

fn read(rel: &str) -> Option<String> {
    let path = test_fixtures::require(rel, "dvb_dash")?;
    Some(std::fs::read_to_string(path).expect("read DVB-DASH fixture"))
}

fn check(text: &str) -> Report {
    let mut report = Report::with_cap(100_000);
    check_dash_mpd(text, &mut report, &test_harness::limits::dash());
    report
}

fn severities(report: &Report, rule: &str) -> Vec<Severity> {
    report
        .findings()
        .iter()
        .filter(|f| f.rule_id == rule)
        .map(|f| f.severity)
        .collect()
}

fn dvb_counts(report: &Report) -> BTreeMap<String, usize> {
    let mut out = BTreeMap::new();
    for f in report
        .findings()
        .iter()
        .filter(|f| f.rule_id.starts_with(DVB_PREFIX))
    {
        *out.entry(f.rule_id.clone()).or_insert(0) += 1;
    }
    out
}

fn replace_once(text: &str, from: &str, to: &str) -> String {
    assert_eq!(text.matches(from).count(), 1, "edit anchor {from:?}");
    text.replacen(from, to, 1)
}

/// The byte range of the element that opens at the one `start` and closes at
/// the next `end`.
fn block(text: &str, start: &str, end: &str) -> std::ops::Range<usize> {
    assert_eq!(text.matches(start).count(), 1, "block anchor {start:?}");
    let from = text.find(start).expect("block start");
    let to = from + text[from..].find(end).expect("block end") + end.len();
    from..to
}

fn edit_block(text: &str, start: &str, from: &str, to: &str) -> String {
    let range = block(text, start, SET_END);
    let edited = replace_once(&text[range.clone()], from, to);
    format!("{}{edited}{}", &text[..range.start], &text[range.end..])
}

fn repeat_block(
    text: &str,
    start: &str,
    end: &str,
    copies: usize,
    rename: fn(&str, usize) -> String,
) -> String {
    let range = block(text, start, end);
    let original = &text[range.clone()];
    let repeated: String = (0..copies).map(|i| rename(original, i)).collect();
    format!("{}{repeated}{}", &text[..range.start], &text[range.end..])
}

fn second_video_representation(text: &str) -> String {
    replace_once(
        text,
        LIVESIM_VIDEO_REP,
        &format!(
            "{LIVESIM_VIDEO_REP}{}",
            LIVESIM_VIDEO_REP
                .replace("V300", "V600")
                .replace("300000", "600000")
        ),
    )
}

const LIVESIM_TEMPLATE: &str = r#"<SegmentTemplate startNumber="1" initialization="$RepresentationID$/init.mp4" duration="2" media="$RepresentationID$/$Number$.m4s"/>"#;
const EXT_LIVE: &str = ",urn:dvb:dash:profile:dvb-dash:isoff-ext-live:2014";
const EXT_ON_DEMAND: &str = ",urn:dvb:dash:profile:dvb-dash:isoff-ext-on-demand:2014";

/// The livesim MPD with its video AdaptationSet addressed by a
/// `SegmentTimeline` of `entries` at a timescale of 10.
fn video_timeline(text: &str, entries: &str) -> String {
    let timeline = format!(
        r#"<SegmentTemplate timescale="10" startNumber="1" initialization="$RepresentationID$/init.mp4" media="$RepresentationID$/$Number$.m4s"><SegmentTimeline>{entries}</SegmentTimeline></SegmentTemplate>"#
    );
    edit_block(text, VIDEO_SET, LIVESIM_TEMPLATE, &timeline)
}

/// The livesim MPD turned On Demand (clause 4.2.6): no SegmentTemplate
/// anywhere, each Representation with its own relative BaseURL and an
/// indexed `SegmentBase` (clauses 4.2.7, 4.2.8, 4.3).
fn on_demand(text: &str) -> String {
    assert_eq!(text.matches(LIVESIM_TEMPLATE).count(), 2);
    let audio = replace_once(
        &text.replace(LIVESIM_TEMPLATE, ""),
        "</Representation>",
        &format!("<BaseURL>A48.mp4</BaseURL>{SEGMENT_BASE}</Representation>"),
    );
    replace_once(
        &audio,
        r#"sar="1:1"/>"#,
        &format!(r#"sar="1:1"><BaseURL>V300.mp4</BaseURL>{SEGMENT_BASE}</Representation>"#),
    )
}

/// [`on_demand`] with the `isoff-ext-on-demand` profile its Representations need.
fn declared_on_demand(text: &str) -> String {
    replace_once(&on_demand(text), EXT_LIVE, EXT_ON_DEMAND)
}

/// [`declared_on_demand`] with a second video Representation.
fn on_demand_two_videos(text: &str) -> String {
    let od = declared_on_demand(text);
    let range = block(&od, r#"<Representation id="V300""#, "</Representation>");
    let rep = od[range.clone()].to_owned();
    format!(
        "{}{rep}{}{}",
        &od[..range.start],
        rep.replace("V300", "V600"),
        &od[range.end..]
    )
}

/// The livesim video AdaptationSet addressed by a `SegmentTemplate` of
/// `duration` ms plus `extra` attributes.
fn video_template(text: &str, duration: u32, extra: &str) -> String {
    edit_block(
        text,
        VIDEO_SET,
        LIVESIM_TEMPLATE,
        &format!(
            r#"<SegmentTemplate timescale="1000" duration="{duration}" {extra} startNumber="1" initialization="$RepresentationID$/init.mp4" media="$RepresentationID$/$Number$.m4s"/>"#
        ),
    )
}

/// The MPD padded with a comment to exactly `total` bytes.
fn padded_to(text: &str, total: usize) -> String {
    let frame = "<!---->".len();
    let pad = total - text.len() - frame;
    let out = replace_once(text, "</MPD>", &format!("<!--{}--></MPD>", "x".repeat(pad)));
    assert_eq!(out.len(), total);
    out
}

fn periods(text: &str, count: usize) -> String {
    let range = block(text, "<Period ", "</Period>");
    let period = &text[range.clone()];
    let repeated: String = (0..count)
        .map(|i| period.replace(r#"id="precambrian""#, &format!(r#"id="p{i}""#)))
        .collect();
    format!("{}{repeated}{}", &text[..range.start], &text[range.end..])
}

fn audio_sets(text: &str, count: usize) -> String {
    let range = block(text, AUDIO_SET, SET_END);
    let set = &text[range.clone()];
    format!(
        "{}{}{}",
        &text[..range.start],
        set.repeat(count),
        &text[range.end..]
    )
}

fn video_representations(text: &str, count: usize) -> String {
    let reps: String = (0..count)
        .map(|i| LIVESIM_VIDEO_REP.replace("V300", &format!("V{i}")))
        .collect();
    replace_once(text, LIVESIM_VIDEO_REP, &reps)
}

struct Case {
    name: &'static str,
    fixture: &'static str,
    edit: fn(&str) -> String,
    rule: &'static str,
    severity: Severity,
    schema_valid: bool,
}

fn negative_cases() -> Vec<Case> {
    vec![
        Case {
            name: "an MPD one byte over 256 Kbytes",
            fixture: LIVESIM,
            edit: |t| padded_to(t, MPD_BYTES + 1),
            rule: DvbDashRule::MpdSize.name(),
            severity: Severity::Error,
            schema_valid: true,
        },
        Case {
            name: "65 Periods",
            fixture: LIVESIM,
            edit: |t| periods(t, PERIODS + 1),
            rule: DvbDashRule::PeriodCount.name(),
            severity: Severity::Error,
            schema_valid: true,
        },
        Case {
            name: "17 AdaptationSets in one Period",
            fixture: LIVESIM,
            edit: |t| audio_sets(t, SETS),
            rule: DvbDashRule::AdaptationSetCount.name(),
            severity: Severity::Error,
            schema_valid: true,
        },
        Case {
            name: "17 Representations in the video AdaptationSet",
            fixture: LIVESIM,
            edit: |t| video_representations(t, REPRESENTATIONS + 1),
            rule: DvbDashRule::RepresentationCount.name(),
            severity: Severity::Error,
            schema_valid: true,
        },
        Case {
            name: "950 ms audio segments",
            fixture: G20,
            edit: |t| replace_once(t, r#"duration="1000000""#, r#"duration="950000""#),
            rule: DvbDashRule::SegmentDurationMin.name(),
            severity: Severity::Error,
            schema_valid: true,
        },
        Case {
            name: "16 s video segments",
            fixture: G20,
            edit: |t| replace_once(t, r#"duration="8000000""#, r#"duration="16000000""#),
            rule: DvbDashRule::SegmentDurationMax.name(),
            severity: Severity::Error,
            schema_valid: true,
        },
        Case {
            name: "an audio AdaptationSet addressed by a SegmentList",
            fixture: G20,
            edit: |t| {
                let range = block(
                    t,
                    r#"<SegmentTemplate timescale="1000000" duration="1000000""#,
                    "/>",
                );
                format!(
                    r#"{}<SegmentList timescale="1000000" duration="1000000"><Initialization sourceURL="init-stream3.m4s"/><SegmentURL media="chunk-stream3-00001.m4s"/></SegmentList>{}"#,
                    &t[..range.start],
                    &t[range.end..]
                )
            },
            rule: DvbDashRule::SegmentList.name(),
            severity: Severity::Warning,
            schema_valid: true,
        },
        Case {
            name: "two video AdaptationSets, neither Role main",
            fixture: LIVESIM,
            edit: |t| {
                let alternate = edit_block(t, VIDEO_SET, r#"value="main""#, r#"value="alternate""#);
                repeat_block(&alternate, VIDEO_SET, SET_END, 2, |a, _| a.to_owned())
            },
            rule: DvbDashRule::VideoMainRole.name(),
            severity: Severity::Error,
            schema_valid: true,
        },
        Case {
            name: "a Period xlink resolved on request",
            fixture: G20,
            edit: |t| {
                replace_once(
                    t,
                    r#"<Period id="0" start="PT0.0S">"#,
                    r#"<Period id="0" start="PT0.0S" xlink:href="https://example.com/period.xml" xlink:actuate="onRequest">"#,
                )
            },
            rule: DvbDashRule::XlinkOnRequest.name(),
            severity: Severity::Warning,
            schema_valid: true,
        },
        Case {
            name: "an AdaptationSet without @contentType",
            fixture: LIVESIM,
            edit: |t| replace_once(t, r#" contentType="audio""#, ""),
            rule: DvbDashRule::ContentType.name(),
            severity: Severity::Warning,
            schema_valid: true,
        },
        Case {
            name: "two Representations without segment alignment",
            fixture: LIVESIM,
            edit: |t| {
                edit_block(
                    &second_video_representation(t),
                    VIDEO_SET,
                    r#"segmentAlignment="true""#,
                    r#"segmentAlignment="false""#,
                )
            },
            rule: DvbDashRule::Switching.name(),
            severity: Severity::Warning,
            schema_valid: true,
        },
        Case {
            name: "two Representations starting with SAP type 3",
            fixture: LIVESIM,
            edit: |t| {
                edit_block(
                    &second_video_representation(t),
                    VIDEO_SET,
                    r#"startWithSAP="1""#,
                    r#"startWithSAP="3""#,
                )
            },
            rule: DvbDashRule::Switching.name(),
            severity: Severity::Warning,
            schema_valid: true,
        },
        Case {
            name: "two Representations in a dynamic MPD without @maxSegmentDuration",
            fixture: LIVESIM2,
            edit: |t| {
                let two = replace_once(
                    t,
                    LIVESIM2_VIDEO_REP,
                    &format!(
                        "{LIVESIM2_VIDEO_REP}{}",
                        LIVESIM2_VIDEO_REP.replace("V300", "V600")
                    ),
                );
                replace_once(&two, r#" maxSegmentDuration="PT2.006S""#, "")
            },
            rule: DvbDashRule::Switching.name(),
            severity: Severity::Warning,
            schema_valid: true,
        },
        Case {
            name: "@startWithSAP 7, outside the SAP types",
            fixture: LIVESIM,
            edit: |t| edit_block(t, VIDEO_SET, r#"startWithSAP="1""#, r#"startWithSAP="7""#),
            rule: PARSE_ERROR,
            severity: Severity::Error,
            schema_valid: false,
        },
        Case {
            name: "@segmentAlignment neither a boolean nor a count",
            fixture: LIVESIM,
            edit: |t| {
                edit_block(
                    t,
                    VIDEO_SET,
                    r#"segmentAlignment="true""#,
                    r#"segmentAlignment="aligned""#,
                )
            },
            rule: PARSE_ERROR,
            severity: Severity::Error,
            schema_valid: false,
        },
        Case {
            name: "a live AdaptationSet without a SegmentTemplate",
            fixture: LIVESIM,
            edit: |t| {
                let range = block(t, AUDIO_SET, SET_END);
                let set = &t[range.clone()];
                let template = block(set, "<SegmentTemplate ", "/>");
                format!(
                    "{}{}{}{}",
                    &t[..range.start],
                    &set[..template.start],
                    &set[template.end..],
                    &t[range.end..]
                )
            },
            rule: DvbDashRule::LiveAddressing.name(),
            severity: Severity::Warning,
            schema_valid: true,
        },
        Case {
            name: "a WebM video AdaptationSet",
            fixture: LIVESIM,
            edit: |t| {
                edit_block(
                    t,
                    VIDEO_SET,
                    r#"mimeType="video/mp4""#,
                    r#"mimeType="video/webm""#,
                )
            },
            rule: DvbDashRule::MimeType.name(),
            severity: Severity::Warning,
            schema_valid: true,
        },
        Case {
            name: "no isoff-ext-live profile to infer",
            fixture: LIVESIM,
            edit: |t| replace_once(t, EXT_LIVE, ""),
            rule: DvbDashRule::RepresentationProfile.name(),
            severity: Severity::Warning,
            schema_valid: true,
        },
        Case {
            name: "a Representation with an absolute BaseURL",
            fixture: LIVESIM,
            edit: |t| {
                replace_once(
                    t,
                    LIVESIM_VIDEO_REP,
                    &LIVESIM_VIDEO_REP.replace(
                        "/>",
                        "><BaseURL>https://cdn.example.com/V300/</BaseURL></Representation>",
                    ),
                )
            },
            rule: DvbDashRule::AbsoluteBaseUrl.name(),
            severity: Severity::Warning,
            schema_valid: true,
        },
        Case {
            name: "@availabilityTimeOffset beyond the 8 s segment",
            fixture: G20,
            edit: |t| {
                replace_once(
                    t,
                    r#"availabilityTimeOffset="7.500""#,
                    r#"availabilityTimeOffset="8.500""#,
                )
            },
            rule: DvbDashRule::AvailabilityTimeOffset.name(),
            severity: Severity::Error,
            schema_valid: true,
        },
        Case {
            name: "a video Representation without @frameRate",
            fixture: LIVESIM,
            edit: |t| replace_once(t, r#" frameRate="60/2""#, ""),
            rule: DvbDashRule::VideoRepresentationAttributes.name(),
            severity: Severity::Error,
            schema_valid: true,
        },
        Case {
            name: "a video Representation without @sar",
            fixture: LIVESIM,
            edit: |t| replace_once(t, r#" sar="1:1""#, ""),
            rule: DvbDashRule::VideoSar.name(),
            severity: Severity::Warning,
            schema_valid: true,
        },
        Case {
            name: "a video AdaptationSet without @par",
            fixture: LIVESIM,
            edit: |t| replace_once(t, r#" par="16:9""#, ""),
            rule: DvbDashRule::VideoAdaptationSetAttributes.name(),
            severity: Severity::Warning,
            schema_valid: true,
        },
        Case {
            name: "a video AdaptationSet without @maxWidth",
            fixture: LIVESIM,
            edit: |t| replace_once(t, r#" maxWidth="640""#, ""),
            rule: DvbDashRule::VideoAdaptationSetAttributes.name(),
            severity: Severity::Warning,
            schema_valid: true,
        },
        Case {
            name: "a dynamic MPD without UTCTiming",
            fixture: LIVESIM2,
            edit: |t| {
                let range = block(t, "<UTCTiming ", "</UTCTiming>");
                format!("{}{}", &t[..range.start], &t[range.end..])
            },
            rule: DvbDashRule::UtcTiming.name(),
            severity: Severity::Warning,
            schema_valid: true,
        },
        Case {
            name: "a dynamic MPD whose only UTCTiming is the direct scheme",
            fixture: LIVESIM2,
            edit: |t| {
                replace_once(
                    t,
                    "urn:mpeg:dash:utc:http-xsdate:2014",
                    "urn:mpeg:dash:utc:direct:2014",
                )
            },
            rule: DvbDashRule::UtcTiming.name(),
            severity: Severity::Warning,
            schema_valid: true,
        },
        Case {
            name: "a 500 ms timeline segment before the last",
            fixture: LIVESIM,
            edit: |t| video_timeline(t, r#"<S t="0" d="20" r="2"/><S d="5"/><S d="20"/>"#),
            rule: DvbDashRule::SegmentDurationMin.name(),
            severity: Severity::Error,
            schema_valid: true,
        },
        Case {
            name: "a repeated 500 ms last timeline entry",
            fixture: LIVESIM,
            edit: |t| video_timeline(t, r#"<S t="0" d="20" r="2"/><S d="5" r="1"/>"#),
            rule: DvbDashRule::SegmentDurationMin.name(),
            severity: Severity::Error,
            schema_valid: true,
        },
        Case {
            name: "an On Demand Period without the isoff-ext-on-demand profile",
            fixture: LIVESIM,
            edit: on_demand,
            rule: DvbDashRule::RepresentationProfile.name(),
            severity: Severity::Warning,
            schema_valid: true,
        },
        Case {
            name: "a video AdaptationSet without @maxHeight",
            fixture: LIVESIM,
            edit: |t| replace_once(t, r#" maxHeight="360""#, ""),
            rule: DvbDashRule::VideoAdaptationSetAttributes.name(),
            severity: Severity::Warning,
            schema_valid: true,
        },
        Case {
            name: "a video AdaptationSet without @maxFrameRate",
            fixture: LIVESIM,
            edit: |t| replace_once(t, r#" maxFrameRate="60/2""#, ""),
            rule: DvbDashRule::VideoAdaptationSetAttributes.name(),
            severity: Severity::Warning,
            schema_valid: true,
        },
        Case {
            name: "a video Representation without @width",
            fixture: LIVESIM,
            edit: |t| replace_once(t, r#" width="640""#, ""),
            rule: DvbDashRule::VideoRepresentationAttributes.name(),
            severity: Severity::Error,
            schema_valid: true,
        },
        Case {
            name: "a video Representation without @height",
            fixture: LIVESIM,
            edit: |t| replace_once(t, r#" height="360""#, ""),
            rule: DvbDashRule::VideoRepresentationAttributes.name(),
            severity: Severity::Error,
            schema_valid: true,
        },
        Case {
            name: "959 ms video segments",
            fixture: LIVESIM,
            edit: |t| video_template(t, 959, ""),
            rule: DvbDashRule::SegmentDurationMin.name(),
            severity: Severity::Error,
            schema_valid: true,
        },
        Case {
            name: "15.001 s video segments",
            fixture: LIVESIM,
            edit: |t| video_template(t, 15_001, ""),
            rule: DvbDashRule::SegmentDurationMax.name(),
            severity: Severity::Error,
            schema_valid: true,
        },
        Case {
            name: "a single short @duration segment in a longer Period",
            fixture: LIVESIM,
            edit: |t| video_template(t, 500, ""),
            rule: DvbDashRule::SegmentDurationMin.name(),
            severity: Severity::Error,
            schema_valid: true,
        },
        Case {
            name: "a Period SegmentList",
            fixture: LIVESIM,
            edit: |t| {
                replace_once(
                    t,
                    r#"<Period id="precambrian" start="PT0S">"#,
                    r#"<Period id="precambrian" start="PT0S"><SegmentList duration="2"><SegmentURL media="p.m4s"/></SegmentList>"#,
                )
            },
            rule: DvbDashRule::PeriodSegmentList.name(),
            severity: Severity::Error,
            schema_valid: true,
        },
        Case {
            name: "a live Representation addressed by its own template beside one without",
            fixture: LIVESIM,
            edit: |t| {
                let reps = format!(
                    "{}{}",
                    LIVESIM_VIDEO_REP
                        .replace("/>", &format!(">{LIVESIM_TEMPLATE}</Representation>")),
                    LIVESIM_VIDEO_REP.replace("V300", "V600")
                );
                let moved = edit_block(t, VIDEO_SET, LIVESIM_TEMPLATE, "");
                replace_once(&moved, LIVESIM_VIDEO_REP, &reps)
            },
            rule: DvbDashRule::LiveAddressing.name(),
            severity: Severity::Warning,
            schema_valid: true,
        },
        Case {
            name: "an On Demand AdaptationSet of two Representations without subsegment alignment",
            fixture: LIVESIM,
            edit: on_demand_two_videos,
            rule: DvbDashRule::OnDemandSwitching.name(),
            severity: Severity::Warning,
            schema_valid: true,
        },
        Case {
            name: "an On Demand AdaptationSet of two Representations starting subsegments with SAP 3",
            fixture: LIVESIM,
            edit: |t| {
                edit_block(
                    &on_demand_two_videos(t),
                    VIDEO_SET,
                    r#"startWithSAP="1""#,
                    r#"startWithSAP="1" subsegmentAlignment="true" subsegmentStartsWithSAP="3""#,
                )
            },
            rule: DvbDashRule::OnDemandSwitching.name(),
            severity: Severity::Warning,
            schema_valid: true,
        },
        Case {
            name: "an On Demand Representation without a BaseURL",
            fixture: LIVESIM,
            edit: |t| replace_once(&declared_on_demand(t), "<BaseURL>A48.mp4</BaseURL>", ""),
            rule: DvbDashRule::OnDemandAddressing.name(),
            severity: Severity::Warning,
            schema_valid: true,
        },
        Case {
            name: "an On Demand Representation without SegmentBase@indexRange",
            fixture: LIVESIM,
            edit: |t| {
                replace_once(
                    &declared_on_demand(t),
                    &format!("<BaseURL>A48.mp4</BaseURL>{SEGMENT_BASE}"),
                    "<BaseURL>A48.mp4</BaseURL>",
                )
            },
            rule: DvbDashRule::OnDemandAddressing.name(),
            severity: Severity::Warning,
            schema_valid: true,
        },
        Case {
            name: "low latency content without a ServiceDescription",
            fixture: G20,
            edit: |t| {
                let range = block(t, "<ServiceDescription ", "</ServiceDescription>");
                format!("{}{}", &t[..range.start], &t[range.end..])
            },
            rule: DvbDashRule::LowLatencyServiceDescription.name(),
            severity: Severity::Warning,
            schema_valid: true,
        },
        Case {
            name: "low latency content whose ServiceDescription has two Latency elements",
            fixture: G20,
            edit: |t| {
                replace_once(
                    t,
                    r#"<Latency target="3500" referenceId="0"/>"#,
                    r#"<Latency target="3500" referenceId="0"/><Latency target="5000" referenceId="0"/>"#,
                )
            },
            rule: DvbDashRule::LowLatencyServiceDescription.name(),
            severity: Severity::Warning,
            schema_valid: true,
        },
    ]
}

/// Edits that keep a rule met: each must not earn `rule`. The limits sit
/// exactly at the clause 4.5 value, so tightening a limit fails here.
fn met_cases() -> Vec<Case> {
    vec![
        Case {
            name: "an MPD of exactly 256 Kbytes",
            fixture: LIVESIM,
            edit: |t| padded_to(t, MPD_BYTES),
            rule: DvbDashRule::MpdSize.name(),
            severity: Severity::Error,
            schema_valid: true,
        },
        Case {
            name: "64 Periods",
            fixture: LIVESIM,
            edit: |t| periods(t, PERIODS),
            rule: DvbDashRule::PeriodCount.name(),
            severity: Severity::Error,
            schema_valid: true,
        },
        Case {
            name: "16 AdaptationSets in one Period",
            fixture: LIVESIM,
            edit: |t| audio_sets(t, SETS - 1),
            rule: DvbDashRule::AdaptationSetCount.name(),
            severity: Severity::Error,
            schema_valid: true,
        },
        Case {
            name: "16 Representations in the video AdaptationSet",
            fixture: LIVESIM,
            edit: |t| video_representations(t, REPRESENTATIONS),
            rule: DvbDashRule::RepresentationCount.name(),
            severity: Severity::Error,
            schema_valid: true,
        },
        Case {
            name: "960 ms video segments",
            fixture: LIVESIM,
            edit: |t| video_template(t, 960, ""),
            rule: DvbDashRule::SegmentDurationMin.name(),
            severity: Severity::Error,
            schema_valid: true,
        },
        Case {
            name: "15 s video segments",
            fixture: LIVESIM,
            edit: |t| video_template(t, 15_000, ""),
            rule: DvbDashRule::SegmentDurationMax.name(),
            severity: Severity::Error,
            schema_valid: true,
        },
        Case {
            name: "16 s video segments indexed by SegmentTemplate@index (review probe p2)",
            fixture: LIVESIM,
            edit: |t| video_template(t, 16_000, r#"index="$RepresentationID$/$Number$.sidx""#),
            rule: DvbDashRule::SegmentDurationMax.name(),
            severity: Severity::Error,
            schema_valid: true,
        },
        Case {
            name: "16 s video segments with MPD@maxSubsegmentDuration",
            fixture: LIVESIM,
            edit: |t| {
                replace_once(
                    &video_template(t, 16_000, ""),
                    r#"maxSegmentDuration="PT2S""#,
                    r#"maxSegmentDuration="PT16S" maxSubsegmentDuration="PT2S""#,
                )
            },
            rule: DvbDashRule::SegmentDurationMax.name(),
            severity: Severity::Error,
            schema_valid: true,
        },
        Case {
            name: "16 s segments of an AdaptationSet that is neither video nor audio",
            fixture: LIVESIM,
            edit: |t| {
                edit_block(
                    &video_template(t, 16_000, ""),
                    VIDEO_SET,
                    r#"contentType="video""#,
                    r#"contentType="image""#,
                )
            },
            rule: DvbDashRule::SegmentDurationMax.name(),
            severity: Severity::Error,
            schema_valid: true,
        },
        Case {
            name: "a 500 ms segment that is the whole of its Period",
            fixture: LIVESIM,
            edit: |t| {
                replace_once(
                    &video_template(t, 500, ""),
                    r#"mediaPresentationDuration="PT1H""#,
                    r#"mediaPresentationDuration="PT0.4S""#,
                )
            },
            rule: DvbDashRule::SegmentDurationMin.name(),
            severity: Severity::Error,
            schema_valid: true,
        },
        Case {
            name: "a timeline whose one short segment is the last of the Period",
            fixture: LIVESIM,
            edit: |t| video_timeline(t, r#"<S t="0" d="20" r="2"/><S d="5"/>"#),
            rule: DvbDashRule::SegmentDurationMin.name(),
            severity: Severity::Error,
            schema_valid: true,
        },
        Case {
            name: "an absolute BaseURL in an On Demand Period (review probe p1)",
            fixture: LIVESIM,
            edit: |t| {
                replace_once(
                    &declared_on_demand(t),
                    "<BaseURL>V300.mp4</BaseURL>",
                    "<BaseURL>https://cdn.example.com/vod/V300.mp4</BaseURL>",
                )
            },
            rule: DvbDashRule::AbsoluteBaseUrl.name(),
            severity: Severity::Warning,
            schema_valid: true,
        },
        Case {
            name: "an On Demand MPD declaring isoff-ext-on-demand",
            fixture: LIVESIM,
            edit: declared_on_demand,
            rule: DvbDashRule::RepresentationProfile.name(),
            severity: Severity::Warning,
            schema_valid: true,
        },
        Case {
            name: "an On Demand AdaptationSet of two aligned Representations",
            fixture: LIVESIM,
            edit: |t| {
                edit_block(
                    &on_demand_two_videos(t),
                    VIDEO_SET,
                    r#"startWithSAP="1""#,
                    r#"startWithSAP="1" subsegmentAlignment="true" subsegmentStartsWithSAP="1""#,
                )
            },
            rule: DvbDashRule::OnDemandSwitching.name(),
            severity: Severity::Warning,
            schema_valid: true,
        },
        Case {
            name: "a second video AdaptationSet that keeps Role main",
            fixture: LIVESIM,
            edit: |t| repeat_block(t, VIDEO_SET, SET_END, 2, |a, _| a.to_owned()),
            rule: DvbDashRule::VideoMainRole.name(),
            severity: Severity::Error,
            schema_valid: true,
        },
        Case {
            name: "a second Representation that keeps the switching constraints",
            fixture: LIVESIM,
            edit: second_video_representation,
            rule: DvbDashRule::Switching.name(),
            severity: Severity::Warning,
            schema_valid: true,
        },
        Case {
            name: "a second Representation in a dynamic MPD with @maxSegmentDuration",
            fixture: LIVESIM2,
            edit: |t| {
                replace_once(
                    t,
                    LIVESIM2_VIDEO_REP,
                    &format!(
                        "{LIVESIM2_VIDEO_REP}{}",
                        LIVESIM2_VIDEO_REP.replace("V300", "V600")
                    ),
                )
            },
            rule: DvbDashRule::Switching.name(),
            severity: Severity::Warning,
            schema_valid: true,
        },
        Case {
            name: "an upper-case @mimeType",
            fixture: LIVESIM,
            edit: |t| {
                edit_block(
                    t,
                    VIDEO_SET,
                    r#"mimeType="video/mp4""#,
                    r#"mimeType="Video/MP4""#,
                )
            },
            rule: DvbDashRule::MimeType.name(),
            severity: Severity::Warning,
            schema_valid: true,
        },
    ]
}

#[test]
fn each_edit_earns_its_finding_and_the_real_mpd_does_not() {
    let mut failures = Vec::new();
    for case in negative_cases() {
        let Some(text) = read(case.fixture) else {
            return;
        };
        if !severities(&check(&text), case.rule).is_empty() {
            failures.push(format!(
                "{}: the unedited {} already has {}",
                case.name, case.fixture, case.rule
            ));
        }
        let hits = severities(&check(&(case.edit)(&text)), case.rule);
        if hits.is_empty() || hits.iter().any(|s| *s != case.severity) {
            failures.push(format!(
                "{}: {} reported as {hits:?}, want {:?}",
                case.name, case.rule, case.severity
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn every_rule_has_a_real_mpd_negative_case() {
    let covered: Vec<&str> = negative_cases().iter().map(|c| c.rule).collect();
    for rule in DvbDashRule::ALL {
        assert!(
            covered.contains(&rule.name()),
            "{rule} has no negative case"
        );
    }
}

/// The DVB rules of the three real MPDs, pinned: the two livesim MPDs meet
/// every rule, and the ISO example G20 (which names only the 2014 profile)
/// leaves its Representations without the `isoff-ext-live` profile and its
/// three-Representation video AdaptationSet without `@startWithSAP` and the
/// dynamic MPD without `@maxSegmentDuration`.
#[test]
fn the_real_mpds_earn_exactly_their_findings() {
    for (fixture, want) in [
        (LIVESIM, vec![]),
        (LIVESIM2, vec![]),
        (
            G20,
            vec![
                (DvbDashRule::RepresentationProfile.name(), 4),
                (DvbDashRule::Switching.name(), 1),
            ],
        ),
    ] {
        let Some(text) = read(fixture) else {
            return;
        };
        let report = check(&text);
        let want: BTreeMap<String, usize> =
            want.into_iter().map(|(r, n)| (r.to_owned(), n)).collect();
        assert_eq!(
            dvb_counts(&report),
            want,
            "{fixture}: {:?}",
            report.findings()
        );
        let message = &report
            .findings()
            .iter()
            .find(|f| f.rule_id == DvbDashRule::Switching.name())
            .map(|f| f.message.clone())
            .unwrap_or_default();
        if fixture == G20 {
            assert!(message.contains("@startWithSAP is not 1 or 2"), "{message}");
            assert!(message.contains("no @maxSegmentDuration"), "{message}");
            assert!(!message.contains("@segmentAlignment"), "{message}");
        }
    }
}

#[test]
fn edits_that_keep_a_rule_met_earn_nothing() {
    let mut failures = Vec::new();
    for case in met_cases() {
        let Some(text) = read(case.fixture) else {
            return;
        };
        let edited = (case.edit)(&text);
        assert_ne!(edited, text, "{}: the edit changed nothing", case.name);
        let report = check(&edited);
        if !severities(&report, case.rule).is_empty() {
            failures.push(format!("{}: {} reported", case.name, case.rule));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Without a DVB DASH profile URN the clause 4 rules do not apply, however
/// the MPD breaks them.
#[test]
fn an_mpd_without_a_dvb_profile_gets_no_dvb_finding() {
    let Some(text) = read(LIVESIM) else {
        return;
    };
    let plain = replace_once(
        &text,
        ",urn:dvb:dash:profile:dvb-dash:2014,urn:dvb:dash:profile:dvb-dash:isoff-ext-live:2014",
        "",
    );
    let broken = replace_once(&plain, r#" contentType="audio""#, "");
    assert!(dvb_counts(&check(&broken)).is_empty());
    let dvb_2017 = replace_once(
        &broken,
        "http://dashif.org/guidelines/dash-if-simple",
        "urn:dvb:dash:profile:dvb-dash:2017",
    );
    assert!(!severities(&check(&dvb_2017), DvbDashRule::ContentType.name()).is_empty());
}

/// `xmllint --schema` agrees with each case's schema verdict, and for a
/// schema-invalid edit media-doctor reports it too.
#[test]
fn xmllint_oracle_agrees_on_schema_validity() {
    let Some(schema) = test_fixtures::process::xsd::dash_mpd_schema("dvb_dash oracle") else {
        return;
    };
    for fixture in [LIVESIM, LIVESIM2, G20] {
        let Some(text) = read(fixture) else {
            return;
        };
        if let Err(e) = test_fixtures::process::xsd::validate(&schema, "dvb-fixture", &text) {
            panic!("{fixture} is schema-invalid: {e}");
        }
    }
    for case in negative_cases().into_iter().chain(met_cases()) {
        let Some(text) = read(case.fixture) else {
            return;
        };
        let edited = (case.edit)(&text);
        let verdict = test_fixtures::process::xsd::validate(&schema, "dvb-case", &edited);
        assert_eq!(
            verdict.is_ok(),
            case.schema_valid,
            "{}: xmllint said {verdict:?}",
            case.name
        );
        if !case.schema_valid {
            assert!(
                !severities(&check(&edited), case.rule).is_empty(),
                "{}: xmllint rejects it but media-doctor does not",
                case.name
            );
        }
    }
}

/// An AdaptationSet-level SegmentTemplate is checked once for the
/// AdaptationSet, not once per Representation that inherits it (G20's video
/// AdaptationSet has three).
#[test]
fn an_inherited_template_earns_one_finding_per_adaptation_set() {
    let Some(text) = read(G20) else {
        return;
    };
    let edited = replace_once(
        &text,
        r#"availabilityTimeOffset="7.500""#,
        r#"availabilityTimeOffset="8.500""#,
    );
    let report = check(&edited);
    assert_eq!(
        severities(&report, DvbDashRule::AvailabilityTimeOffset.name()).len(),
        1,
        "{:?}",
        report.findings()
    );
}

/// `@availabilityTimeOffset="INF"` is valid ISO/IEC 23009-1 but exceeds any
/// segment duration, and the finding says INF rather than a float rendering.
#[test]
fn an_infinite_availability_time_offset_is_named_inf() {
    let Some(text) = read(G20) else {
        return;
    };
    let edited = replace_once(
        &text,
        r#"availabilityTimeOffset="7.500""#,
        r#"availabilityTimeOffset="INF""#,
    );
    let report = check(&edited);
    let finding = report
        .findings()
        .iter()
        .find(|f| f.rule_id == DvbDashRule::AvailabilityTimeOffset.name())
        .expect("an INF offset is reported");
    assert!(finding.message.contains("INF"), "{}", finding.message);
    assert!(!finding.message.contains("inf s"), "{}", finding.message);
}
