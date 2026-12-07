#![cfg(all(feature = "ttml", feature = "cc-data"))]

use broadcast_common::xml_chars::XmlLimits;
use caption_convert::{Cea608ToWebVtt, ttml_to_srt, ttml_to_webvtt};
use cc_data::decode::Cea608Channel;
use std::path::Path;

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

fn check(name: &str, actual: &str) {
    if let Ok(dir) = std::env::var("GOLDEN_BLESS") {
        std::fs::create_dir_all(&dir).expect("golden dir");
        std::fs::write(Path::new(&dir).join(name), actual).expect("write golden");
        return;
    }
    let path = test_fixtures::path(&format!("golden/captions/{name}"));
    let expected = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path:?}: {e}"));
    assert_eq!(actual, expected, "{name} differs from its golden output");
}

fn ttml(name: &str) -> String {
    std::fs::read_to_string(test_fixtures::path(&format!("subtitles/{name}"))).expect("fixture")
}

#[test]
fn ttml_sources_match_their_goldens() {
    for stem in [
        "subs",
        "imsc1-document-example-822",
        "imsc1.1-ruby-001",
        "imsc1-time-expressions-001",
    ] {
        let xml = ttml(&format!("{stem}.ttml"));
        let vtt = ttml_to_webvtt(&xml, ttml_limits()).expect("vtt");
        check(&format!("{stem}.vtt"), &vtt.text);
        check(
            &format!("{stem}.vtt.report.txt"),
            &format!("{:#?}\n", vtt.report),
        );
        let srt = ttml_to_srt(&xml, ttml_limits()).expect("srt");
        check(&format!("{stem}.srt"), &srt.text);
    }
}

#[test]
fn cea608_to_imsc_matches_its_golden() {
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
    check(
        "cea608-cc1-synthetic.imsc.ttml",
        &conv.into_imsc_text("en").expect("imsc").text,
    );
}
