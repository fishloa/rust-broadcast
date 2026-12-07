#![cfg(all(feature = "ttml", feature = "cc-data"))]

use broadcast_common::xml_chars::XmlLimits;
use caption_convert::{
    Cea608ToWebVtt, Cue, Feature, PlacedCue, Placement, imsc_text_from_srt, imsc_text_from_webvtt,
    parse_ttml, write_imsc_text,
};
use cc_data::decode::Cea608Channel;
use timed_metadata::MediaTime;
use ttml_subtitle::{Document, ImscVersion, Profile, Validator};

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

fn assert_imsc_text(xml: &str) -> Document {
    let doc = Document::parse_str(xml, limits()).expect("our output parses");
    let result = Validator::new(Profile::Text, ImscVersion::V1_1).validate(&doc);
    assert!(
        result.valid,
        "IMSC 1.1 Text validation: {:?}\n{xml}",
        result.errors
    );
    doc
}

fn synthetic_608() -> Cea608ToWebVtt {
    let text = std::fs::read_to_string(test_fixtures::path("captions/cea608-cc1-synthetic.txt"))
        .expect("fixture");
    let mut conv = Cea608ToWebVtt::new(Cea608Channel::Cc1);
    for line in text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
    {
        let mut parts = line.split_whitespace();
        let pts: u64 = parts.next().expect("pts").parse().expect("u64");
        conv.push_cc_data(pts, &test_fixtures::hex_bytes(parts.next().expect("hex")))
            .expect("cc_data");
    }
    conv.finalize(45_000);
    conv
}

#[test]
fn cea608_to_imsc_is_valid_exact_and_carries_the_pac_row() {
    let reference = synthetic_608().into_cues();
    let out = synthetic_608().into_imsc_text("en").expect("imsc");
    assert_imsc_text(&out.text);
    let back = parse_ttml(&out.text, ttml_limits())
        .expect("reads back")
        .plain_cues();
    assert_eq!(back, reference, "times and text survive exactly");
    assert!(out.text.contains("<region"), "{}", out.text);
    assert!(out.report.is_lossless(), "{:?}", out.report);
    assert!(out.text.contains("ttp:tickRate=\"90000\""));
}

#[test]
fn cea608_row_and_column_become_a_region_in_percent_of_the_grid() {
    let placed = [PlacedCue {
        cue: Cue {
            start: MediaTime::from_90khz_ticks(0),
            end: MediaTime::from_90khz_ticks(90_000),
            text: "HI".into(),
        },
        placement: Some(Placement {
            first_row: 14,
            row_count: 1,
            first_column: 8,
        }),
    }];
    let out = write_imsc_text(&placed, "en").expect("imsc");
    assert_imsc_text(&out.text);
    assert!(
        out.text.contains("tts:origin=\"25% 93.333%\""),
        "{}",
        out.text
    );
    assert!(
        out.text.contains("tts:extent=\"75% 6.667%\""),
        "{}",
        out.text
    );
    assert!(out.text.contains("region=\"r14-8-1\""));
}

#[test]
fn cues_without_placement_are_counted_not_hidden() {
    let cues = [PlacedCue::unplaced(Cue {
        start: MediaTime::from_90khz_ticks(0),
        end: MediaTime::from_90khz_ticks(90_000),
        text: "a\nb".into(),
    })];
    let out = write_imsc_text(&cues, "").expect("imsc");
    assert_imsc_text(&out.text);
    assert_eq!(
        out.report
            .get(Feature::PlacementUnavailable)
            .expect("reported")
            .occurrences,
        1
    );
    assert!(out.text.contains("<br/>"));
}

#[test]
fn webvtt_and_srt_round_trip_through_imsc() {
    let vtt = "WEBVTT\n\n00:00:01.000 --> 00:00:02.500\nHello &amp; <b>x</b>\nsecond\n\n00:00:03.000 --> 00:00:04.000\nlater\n";
    let out = imsc_text_from_webvtt(vtt, "en").expect("imsc");
    assert_imsc_text(&out.text);
    let cues = parse_ttml(&out.text, ttml_limits())
        .expect("reads")
        .plain_cues();
    assert_eq!(cues.len(), 2);
    assert_eq!(cues[0].start.ticks_90khz(), 90_000);
    assert_eq!(cues[0].end.ticks_90khz(), 225_000);
    assert_eq!(cues[0].text.lines().count(), 2);
    let srt = "1\n00:00:01,000 --> 00:00:02,000\nhi\n\n";
    let out = imsc_text_from_srt(srt, "en").expect("imsc");
    assert_imsc_text(&out.text);
    assert!(out.report.is_lossless());
    let settings = "WEBVTT\n\n00:00:01.000 --> 00:00:02.000 align:start\nhi\n";
    let out = imsc_text_from_webvtt(settings, "en").expect("imsc");
    assert!(out.report.get(Feature::SourceConstruct).is_some());
}
