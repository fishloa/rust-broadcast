#![cfg(feature = "std")]

use ttml_subtitle::Document;
use ttml_subtitle::flatten::{FindingKind, FlattenLimits, Flattened, TextAlign, flatten};

const LIMITS: FlattenLimits =
    FlattenLimits::for_profile(broadcast_core::Profile::Headend).with_max_style_depth(64);

const NS: &str = "xmlns=\"http://www.w3.org/ns/ttml\" xmlns:tts=\"http://www.w3.org/ns/ttml#styling\" xmlns:ttp=\"http://www.w3.org/ns/ttml#parameter\"";

fn doc(xml: &str) -> Flattened {
    let doc = Document::parse_str(xml, crate::test_limits()).expect("parse");
    flatten(&doc, LIMITS).expect("flatten")
}

fn fixture(name: &str) -> Flattened {
    let xml = std::fs::read_to_string(test_fixtures::path(&format!("subtitles/{name}")))
        .expect("fixture");
    doc(&xml)
}

fn text(p: &ttml_subtitle::flatten::Paragraph) -> Vec<String> {
    p.lines
        .iter()
        .map(|l| l.iter().map(|r| r.text.as_str()).collect::<String>())
        .collect()
}

const MS: u128 = 1_000_000;

/// Only a hang or an exponential walk can take this long, however busy the machine.
const HANG_GUARD: std::time::Duration = std::time::Duration::from_secs(60);

#[test]
fn authored_document_times_text_region_and_style() {
    let f = fixture("subs.ttml");
    assert_eq!(f.paragraphs.len(), 4);
    let p = &f.paragraphs[0];
    assert_eq!((p.begin_ns, p.end_ns), (1000 * MS, 3500 * MS));
    assert_eq!(text(p), ["Hello, world!"]);
    assert!(p.lines[0].iter().any(|r| r.italic && r.text == "world"));
    assert_eq!(p.text_align, Some(TextAlign::Center));
    let region = p.region.as_ref().expect("region");
    assert_eq!(region.origin.expect("origin").0.to_string(), "10%");
    assert_eq!(region.extent.expect("extent").1.to_string(), "15%");
    assert_eq!(
        text(&f.paragraphs[1]),
        ["Two lines of text", "with a second line"]
    );
    assert_eq!(text(&f.paragraphs[2]), ["café 日本語 & <tag>"]);
    assert!(
        f.findings
            .iter()
            .any(|x| x.kind == FindingKind::StyleNotCarried("tts:color"))
    );
}

#[test]
fn whitespace_collapses_and_br_breaks_lines() {
    let f = fixture("imsc1-document-example-822.ttml");
    assert_eq!(
        text(&f.paragraphs[0]),
        [
            "Twinkle, twinkle, little bat!",
            "How I wonder where you're at!"
        ]
    );
}

#[test]
fn seq_container_frames_and_ticks_resolve_exactly() {
    let f = fixture("imsc1-time-expressions-001.ttml");
    assert_eq!(f.paragraphs[0].end_ns, 1200 * MS);
    assert_eq!(f.paragraphs[1].begin_ns, 1200 * MS);
    assert_eq!(f.paragraphs[1].end_ns, (1200 + 72_000) * MS);
    assert_eq!(f.paragraphs[3].end_ns - f.paragraphs[3].begin_ns, 1001 * MS);
    assert_eq!(f.paragraphs[4].end_ns - f.paragraphs[4].begin_ns, 2000 * MS);
}

#[test]
fn ruby_annotation_is_dropped_and_reported() {
    let f = fixture("imsc1.1-ruby-001.ttml");
    assert_eq!(text(&f.paragraphs[0]), ["利用許諾"]);
    assert!(f.findings.iter().any(|x| x.kind == FindingKind::Ruby));
}

#[test]
fn par_nesting_offsets_and_clips() {
    let f = doc(&format!(
        "<tt {NS} xml:lang=\"en\"><body begin=\"20s\" end=\"50s\"><div begin=\"1s\" end=\"21s\">\
         <p begin=\"0s\" end=\"5s\">a</p><p begin=\"5s\" end=\"40s\">b</p></div></body></tt>"
    ));
    assert_eq!(f.paragraphs[0].begin_ns, 21_000 * MS);
    assert_eq!(f.paragraphs[0].end_ns, 26_000 * MS);
    assert_eq!(f.paragraphs[1].begin_ns, 26_000 * MS);
    assert_eq!(f.paragraphs[1].end_ns, 41_000 * MS);
}

#[test]
fn nested_div_seq_is_read_from_the_unmodelled_subtree() {
    let f = doc(&format!(
        "<tt {NS} xml:lang=\"en\"><body><div timeContainer=\"seq\" begin=\"10s\">\
         <div><p begin=\"0s\" end=\"2s\">one</p></div>\
         <div begin=\"1s\"><p begin=\"0s\" end=\"2s\"><span tts:fontWeight=\"bold\">two</span></p></div>\
         </div></body></tt>"
    ));
    assert_eq!(f.paragraphs.len(), 2);
    assert_eq!(f.paragraphs[0].begin_ns, 10_000 * MS);
    assert_eq!(f.paragraphs[0].end_ns, 12_000 * MS);
    assert_eq!(f.paragraphs[1].begin_ns, 13_000 * MS);
    assert!(f.paragraphs[1].lines[0][0].bold);
}

#[test]
fn unbounded_and_zero_duration_paragraphs_are_reported_not_dropped_silently() {
    let f = doc(&format!(
        "<tt {NS} xml:lang=\"en\"><body><div><p begin=\"1s\">open</p></div>\
         <div timeContainer=\"seq\"><p begin=\"1s\">zero</p></div></body></tt>"
    ));
    assert!(f.paragraphs.is_empty());
    assert!(
        f.findings
            .iter()
            .any(|x| x.kind == FindingKind::UnboundedEnd)
    );
    assert!(
        f.findings
            .iter()
            .any(|x| x.kind == FindingKind::ZeroDuration)
    );
}

#[test]
fn clock_time_base_is_refused() {
    let doc = Document::parse_str(
        &format!("<tt {NS} xml:lang=\"en\" ttp:timeBase=\"clock\"><body/></tt>"),
        crate::test_limits(),
    )
    .expect("parse");
    assert!(flatten(&doc, LIMITS).is_err());
}

#[test]
fn the_style_chain_depth_is_the_callers() {
    let xml = format!(
        "<tt {NS} xml:lang=\"en\"><head><styling>\
         <style xml:id=\"a\" style=\"b\"/>\
         <style xml:id=\"b\" tts:textAlign=\"right\"/>\
         </styling></head><body><div><p style=\"a\" begin=\"0s\" end=\"1s\">x</p></div></body></tt>"
    );
    let parsed = Document::parse_str(&xml, crate::test_limits()).expect("parse");
    let deep = flatten(&parsed, LIMITS).expect("flatten");
    assert_eq!(deep.paragraphs[0].text_align, Some(TextAlign::Right));
    let shallow = flatten(
        &parsed,
        FlattenLimits::for_profile(broadcast_core::Profile::Headend).with_max_style_depth(0),
    )
    .expect("flatten");
    assert_eq!(shallow.paragraphs[0].text_align, None);
}

fn styled(styles: &str, p_style: &str) -> Flattened {
    doc(&format!(
        "<tt {NS} xml:lang=\"en\"><head><styling>{styles}</styling></head>\
         <body><div><p style=\"{p_style}\" begin=\"0s\" end=\"1s\">x</p></div></body></tt>"
    ))
}

fn occurrences(f: &Flattened, kind: FindingKind) -> usize {
    f.findings
        .iter()
        .find(|x| x.kind == kind)
        .map_or(0, |x| x.occurrences)
}

#[test]
fn a_style_naming_itself_is_a_reported_cycle_that_keeps_its_own_values() {
    let started = std::time::Instant::now();
    let f = styled(
        "<style xml:id=\"a\" style=\"a a\" tts:textAlign=\"right\"/>",
        "a",
    );
    assert!(started.elapsed() < HANG_GUARD);
    assert_eq!(f.paragraphs[0].text_align, Some(TextAlign::Right));
    assert_eq!(occurrences(&f, FindingKind::StyleCycle), 2);
}

#[test]
fn a_two_cycle_is_reported_and_each_style_keeps_its_own_values() {
    let f = styled(
        "<style xml:id=\"a\" style=\"b\" tts:textAlign=\"right\"/>\
         <style xml:id=\"b\" style=\"a\" tts:fontStyle=\"italic\"/>",
        "a",
    );
    assert_eq!(f.paragraphs[0].text_align, Some(TextAlign::Right));
    assert!(occurrences(&f, FindingKind::StyleCycle) >= 1);
}

#[test]
fn a_deep_diamond_resolves_in_linear_time() {
    const LEVELS: usize = 40;
    let mut styles = String::new();
    for i in 0..LEVELS {
        styles.push_str(&format!(
            "<style xml:id=\"s{i}\" style=\"s{n} s{n}\"/>",
            n = i + 1
        ));
    }
    styles.push_str(&format!(
        "<style xml:id=\"s{LEVELS}\" tts:textAlign=\"end\"/>"
    ));
    let started = std::time::Instant::now();
    let f = styled(&styles, "s0 s0 s0 s0");
    assert!(started.elapsed() < HANG_GUARD);
    assert_eq!(f.paragraphs[0].text_align, Some(TextAlign::End));
    assert_eq!(occurrences(&f, FindingKind::StyleCycle), 0);
    assert_eq!(occurrences(&f, FindingKind::StyleChainTooDeep), 0);
}

#[test]
fn a_chain_past_the_limit_is_reported() {
    let f = styled(
        "<style xml:id=\"a\" style=\"b\"/><style xml:id=\"b\" tts:textAlign=\"right\"/>",
        "a",
    );
    assert_eq!(occurrences(&f, FindingKind::StyleChainTooDeep), 0);
    let parsed = Document::parse_str(
        &format!(
            "<tt {NS} xml:lang=\"en\"><head><styling>\
             <style xml:id=\"a\" style=\"b\"/><style xml:id=\"b\" tts:textAlign=\"right\"/>\
             </styling></head><body><div><p style=\"a\" begin=\"0s\" end=\"1s\">x</p></div></body></tt>"
        ),
        crate::test_limits(),
    )
    .expect("parse");
    let shallow = flatten(
        &parsed,
        FlattenLimits::for_profile(broadcast_core::Profile::Headend).with_max_style_depth(0),
    )
    .expect("flatten");
    assert_eq!(occurrences(&shallow, FindingKind::StyleChainTooDeep), 1);
}
