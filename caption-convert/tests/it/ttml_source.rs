#![cfg(feature = "ttml")]

use broadcast_common::xml_chars::XmlLimits;
use caption_convert::{Feature, parse_srt, parse_ttml, parse_webvtt, ttml_to_srt, ttml_to_webvtt};
use ttml_subtitle::flatten::FindingKind;

const TICKS_PER_SECOND: u64 = 90_000;

fn ttml_limits() -> caption_convert::TtmlLimits {
    caption_convert::TtmlLimits::for_profile(broadcast_core::Profile::Headend)
        .with_xml(limits())
        .with_max_style_depth(64)
}

fn limits() -> XmlLimits {
    XmlLimits::for_profile(broadcast_core::Profile::Headend)
        .with_max_bytes(1 << 24)
        .with_max_depth(128)
        .with_max_elements(1_000_000)
        .with_max_attribute_bytes(1 << 16)
        .with_max_attributes(256)
}

fn fixture(name: &str) -> String {
    std::fs::read_to_string(test_fixtures::path(&format!("subtitles/{name}"))).expect("fixture")
}

const NS: &str =
    "xmlns=\"http://www.w3.org/ns/ttml\" xmlns:tts=\"http://www.w3.org/ns/ttml#styling\"";

/// Only a hang or an exponential walk can take this long, however busy the machine.
const HANG_GUARD: std::time::Duration = std::time::Duration::from_secs(60);

#[test]
fn authored_document_to_webvtt_carries_timing_text_and_style_and_reports_placement() {
    let out = ttml_to_webvtt(&fixture("subs.ttml"), ttml_limits()).expect("convert");
    let parsed = parse_webvtt(&out.text).expect("our own output parses");
    assert_eq!(parsed.cues.len(), 4);
    assert_eq!(parsed.cues[0].start.ticks_90khz(), TICKS_PER_SECOND);
    assert_eq!(parsed.cues[0].end.ticks_90khz(), TICKS_PER_SECOND * 7 / 2);
    assert_eq!(parsed.cues[0].text, "Hello, <i>world</i>!");
    assert_eq!(parsed.cues[1].text, "Two lines of text\nwith a second line");
    assert_eq!(parsed.cues[2].text, "café 日本語 & <tag>");
    assert!(out.text.contains("<i>world</i>"), "{}", out.text);
    assert!(
        out.text.contains("00:00:01.000 --> 00:00:03.500\n"),
        "{}",
        out.text
    );
    assert!(!out.text.contains("position:") && !out.text.contains("align:"));
    assert_eq!(
        out.report
            .get(Feature::Placement)
            .expect("placement")
            .occurrences,
        4
    );
    assert_eq!(
        out.report
            .get(Feature::TextAlignment)
            .expect("align")
            .occurrences,
        4
    );
    assert!(out.text.contains("&amp; &lt;tag&gt;"));
    let colour = out
        .report
        .get(Feature::Source(FindingKind::StyleNotCarried("tts:color")))
        .expect("colour is reported");
    assert_eq!(colour.occurrences, 5);
}

#[test]
fn authored_document_to_srt_keeps_text_and_italics_and_reports_placement() {
    let out = ttml_to_srt(&fixture("subs.ttml"), ttml_limits()).expect("convert");
    let cues = parse_srt(&out.text).expect("our own output parses");
    assert_eq!(cues.len(), 4);
    assert_eq!(cues[0].text, "Hello, <i>world</i>!");
    assert!(out.text.contains("00:00:01,000 --> 00:00:03,500"));
    assert_eq!(
        out.report
            .get(Feature::Placement)
            .expect("placement")
            .occurrences,
        4
    );
    assert!(out.report.get(Feature::TextAlignment).is_some());
    assert!(!out.text.contains("position:"));
}

#[test]
fn document_example_flows_text_and_line_break() {
    let out = ttml_to_webvtt(&fixture("imsc1-document-example-822.ttml"), ttml_limits())
        .expect("convert");
    let parsed = parse_webvtt(&out.text).expect("parses");
    assert_eq!(parsed.cues.len(), 1);
    assert_eq!(parsed.cues[0].end.ticks_90khz(), TICKS_PER_SECOND * 10);
    assert_eq!(
        parsed.cues[0].text,
        "Twinkle, twinkle, little bat!\nHow I wonder where you're at!"
    );
    assert!(out.report.get(Feature::TextAlignment).is_some());
}

#[test]
fn frame_and_tick_units_land_on_the_90khz_grid() {
    let cues = parse_ttml(&fixture("imsc1-time-expressions-001.ttml"), ttml_limits())
        .expect("parse")
        .cues;
    let d = |i: usize| cues[i].end.ticks_90khz() - cues[i].start.ticks_90khz();
    assert_eq!(d(3), 1001 * TICKS_PER_SECOND / 1000);
    assert_eq!(d(4), 2 * TICKS_PER_SECOND);
}

#[test]
fn overlapping_paragraphs_stay_overlapping_cues_in_both_targets() {
    let xml = format!(
        "<tt {NS} xml:lang=\"en\"><body><div>\
         <p xml:id=\"a\" begin=\"12s\" end=\"16s\">long</p>\
         <p xml:id=\"b\" begin=\"13.5s\" end=\"14.5s\">short</p></div></body></tt>"
    );
    let vtt = ttml_to_webvtt(&xml, ttml_limits()).expect("vtt");
    let cues = parse_webvtt(&vtt.text).expect("parses").cues;
    assert_eq!(cues.len(), 2);
    assert!(
        cues[1].start.ticks_90khz() < cues[0].end.ticks_90khz(),
        "cues overlap"
    );
    assert!(
        vtt.text
            .contains("\na\n00:00:12.000 --> 00:00:16.000\nlong")
    );
    let srt = ttml_to_srt(&xml, ttml_limits()).expect("srt");
    let cues = parse_srt(&srt.text).expect("parses");
    assert_eq!(cues.len(), 2);
    assert!(cues[1].start.ticks_90khz() < cues[0].end.ticks_90khz());
    assert!(srt.report.get(Feature::Identifier).is_some());
}

#[test]
fn ruby_annotation_text_is_dropped_with_a_report() {
    let out = ttml_to_webvtt(&fixture("imsc1.1-ruby-001.ttml"), ttml_limits()).expect("convert");
    let parsed = parse_webvtt(&out.text).expect("parses");
    assert_eq!(parsed.cues[0].text, "利用許諾");
    assert!(out.report.get(Feature::Source(FindingKind::Ruby)).is_some());
    assert!(!out.report.is_lossless());
}

#[test]
fn bold_and_underline_and_nested_div_timing() {
    let xml = format!(
        "<tt {NS} xml:lang=\"en\"><body><div timeContainer=\"seq\" begin=\"10s\">\
         <div><p begin=\"0s\" end=\"2s\">one</p></div>\
         <div><p begin=\"0s\" end=\"2s\"><span tts:fontWeight=\"bold\" tts:textDecoration=\"underline\">two</span></p></div>\
         </div></body></tt>"
    );
    let out = ttml_to_webvtt(&xml, ttml_limits()).expect("convert");
    assert!(
        out.text.contains("00:00:10.000 --> 00:00:12.000\none\n"),
        "{}",
        out.text
    );
    assert!(
        out.text
            .contains("00:00:12.000 --> 00:00:14.000\n<b><u>two</u></b>\n"),
        "{}",
        out.text
    );
}

#[test]
fn region_placement_is_reported_not_written() {
    let xml = format!(
        "<tt {NS} xml:lang=\"en\"><head><layout><region xml:id=\"r\" tts:origin=\"10% 20%\" tts:extent=\"50% 10%\"/></layout></head>\
         <body region=\"r\"><div><p begin=\"0s\" end=\"1s\">x</p></div></body></tt>"
    );
    let out = ttml_to_webvtt(&xml, ttml_limits()).expect("convert");
    assert!(
        out.text.contains("00:00:00.000 --> 00:00:01.000\nx\n"),
        "{}",
        out.text
    );
    assert_eq!(
        out.report
            .get(Feature::Placement)
            .expect("reported")
            .occurrences,
        1
    );
}

#[test]
fn unbounded_paragraph_is_reported_and_malformed_xml_is_an_error() {
    let xml =
        format!("<tt {NS} xml:lang=\"en\"><body><div><p begin=\"1s\">open</p></div></body></tt>");
    let out = ttml_to_webvtt(&xml, ttml_limits()).expect("convert");
    assert_eq!(out.text, "WEBVTT\n\n");
    assert!(
        out.report
            .get(Feature::Source(FindingKind::UnboundedEnd))
            .is_some()
    );
    assert!(ttml_to_webvtt("<tt", ttml_limits()).is_err());
}

#[test]
fn a_self_referencing_style_converts_at_once_and_reports_the_cycle() {
    let xml = "<tt xmlns=\"http://www.w3.org/ns/ttml\" xmlns:tts=\"http://www.w3.org/ns/ttml#styling\" xml:lang=\"en\">\
        <head><styling><style xml:id=\"a\" style=\"a a\" tts:fontStyle=\"italic\"/></styling></head>\
        <body><div><p style=\"a\" begin=\"0s\" end=\"1s\">x</p></div></body></tt>";
    let started = std::time::Instant::now();
    let cues = parse_ttml(xml, ttml_limits()).expect("parses");
    assert!(started.elapsed() < HANG_GUARD);
    assert_eq!(cues.cues.len(), 1);
    assert!(
        cues.report
            .items
            .iter()
            .any(|i| i.feature == Feature::Source(ttml_subtitle::flatten::FindingKind::StyleCycle))
    );
}

fn one_paragraph(id: &str, body: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?><tt {NS} xml:lang=\"en\"><body><div>\
         <p xml:id=\"{id}\" begin=\"1s\" end=\"2s\" xml:space=\"preserve\">{body}</p></div></body></tt>"
    )
}

#[test]
fn an_id_that_starts_a_webvtt_block_is_not_written_as_the_cue_identifier() {
    for id in ["NOTE", "STYLE", "REGION"] {
        let out = ttml_to_webvtt(&one_paragraph(id, "hello"), ttml_limits()).expect("convert");
        let parsed = parse_webvtt(&out.text).expect("our own output parses");
        assert_eq!(parsed.cues.len(), 1, "{id}: {}", out.text);
        assert!(!parsed.lossy, "{id}: {}", out.text);
        assert!(out.report.get(Feature::Identifier).is_some(), "{id}");
    }
}

#[test]
fn a_lone_cr_in_preserved_text_does_not_end_the_cue_early() {
    let out =
        ttml_to_webvtt(&one_paragraph("c1", "one&#13;&#13;two"), ttml_limits()).expect("convert");
    let parsed = parse_webvtt(&out.text).expect("our own output parses");
    assert_eq!(parsed.cues.len(), 1, "{}", out.text);
    assert_eq!(parsed.cues[0].text, "one\ntwo");
}
