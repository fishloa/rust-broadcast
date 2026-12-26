//! Walks the ISO/IEC 23009-1:2026 Annex B schema
//! (`private/specs/iso_iec_23009-1_dash_2026_ed6_schema/DASH-MPD.xsd`): every
//! element and attribute name of the schema that an MPD carries and the model
//! does not hold is reported by `Mpd::parse_with_dropped`; none is refused.

use std::collections::BTreeSet;

use broadcast_dash::Mpd;

fn schema_text() -> Option<String> {
    let root = test_fixtures::private_root()?;
    let path = root.join("specs/iso_iec_23009-1_dash_2026_ed6_schema/DASH-MPD.xsd");
    std::fs::read_to_string(path).ok()
}

fn local(name: &str) -> String {
    name.rsplit(':').next().unwrap_or("").to_string()
}

/// The local names of every `xs:element` and `xs:attribute` the schema declares.
fn schema_names(text: &str) -> (BTreeSet<String>, BTreeSet<String>) {
    use quick_xml::Reader;
    use quick_xml::events::Event;
    let mut elements = BTreeSet::new();
    let mut attributes = BTreeSet::new();
    let mut r = Reader::from_str(text);
    loop {
        match r.read_event().expect("schema text") {
            Event::Start(e) | Event::Empty(e) => {
                let declared = match local(e.name().as_ref()).as_str() {
                    "element" => Some(&mut elements),
                    "attribute" => Some(&mut attributes),
                    _ => None,
                };
                if let Some(names) = declared {
                    for a in e.attributes().flatten() {
                        if local(a.key.as_ref()) == "name" {
                            names.insert(a.value.to_string());
                        }
                    }
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    (elements, attributes)
}

const BASE: &str = r#"<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="static" minBufferTime="PT1S"><Period id="0"><AdaptationSet mimeType="video/mp4"><SegmentTemplate timescale="1000" duration="2000" media="$Number$.m4s" initialization="init.mp4"/><Representation id="v" bandwidth="1"/></AdaptationSet></Period></MPD>"#;

fn reports_or_holds(xml: &str, needle: &str) -> bool {
    let Ok((model, dropped)) = Mpd::parse_with_dropped(xml.as_bytes(), &crate::support::limits())
    else {
        return false;
    };
    let written = model.to_xml().unwrap_or_default();
    written.contains(&format!("{needle}="))
        || written.contains(&format!("<{needle}"))
        || dropped
            .iter()
            .any(|d| d.element == needle || d.attribute.as_deref() == Some(needle))
}

#[test]
fn every_schema_element_name_is_held_or_reported() {
    let Some(text) = schema_text() else {
        eprintln!("SKIPPED schema_dropped: private schema not checked out");
        return;
    };
    let (elements, _) = schema_names(&text);
    assert!(
        elements.len() > 50,
        "schema walk found {} elements",
        elements.len()
    );
    let mut missing = Vec::new();
    for name in &elements {
        // Put the element in the AdaptationSet where a representation-level
        // child belongs; the parser reads what it models and drops the rest.
        // A descriptor element needs a `@schemeIdUri` to be a valid input.
        let at = BASE.find("<Representation").expect("base");
        let insert: String = match name.as_str() {
            "Representation" => r#"<Representation id="w" bandwidth="2"/>"#.into(),
            "Accessibility" | "Role" | "Rating" | "Viewpoint" | "AudioChannelConfiguration"
            | "ContentProtection" | "EssentialProperty" | "SupplementalProperty"
            | "InbandEventStream" | "FramePacking" | "OutputProtection" => {
                format!(r#"<{name} schemeIdUri="urn:x"/>"#)
            }
            "ProducerReferenceTime" => {
                r#"<ProducerReferenceTime id="1" type="encoder" wallClockTime="2020-01-01T00:00:00Z" presentationTime="0"/>"#.into()
            }
            _ => format!("<{name}/>"),
        };
        let xml = if matches!(
            name.as_str(),
            "SegmentBase" | "SegmentList" | "SegmentTemplate"
        ) {
            // The base carries a SegmentTemplate already; a second segment
            // information element would be refused, not dropped.
            const PLAIN: &str = r#"<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="static" minBufferTime="PT1S"><Period id="0"><AdaptationSet mimeType="video/mp4"><Representation id="v" bandwidth="1"/></AdaptationSet></Period></MPD>"#;
            let at = PLAIN.find("<Representation").expect("plain base");
            format!("{}{}{}", &PLAIN[..at], insert, &PLAIN[at..])
        } else {
            format!("{}{}{}", &BASE[..at], insert, &BASE[at..])
        };
        if !reports_or_holds(&xml, name) {
            missing.push(name.clone());
        }
    }
    assert!(
        missing.is_empty(),
        "schema elements dropped without a report: {missing:?}"
    );
}

#[test]
fn every_schema_attribute_name_is_held_or_reported() {
    let Some(text) = schema_text() else {
        eprintln!("SKIPPED schema_dropped: private schema not checked out");
        return;
    };
    let (_, attributes) = schema_names(&text);
    assert!(
        attributes.len() > 100,
        "schema walk found {} attributes",
        attributes.len()
    );
    let mut missing = Vec::new();
    // Attributes already on the AdaptationSet of the base, and the element to
    // carry an attribute that would repeat one there.
    let used = ["mimeType"];
    for name in &attributes {
        let xml = if used.contains(&name.as_str()) {
            BASE.replace(
                "<Representation id=\"v\" bandwidth=\"1\"/>",
                &format!("<Representation id=\"v\" bandwidth=\"1\" {name}=\"1\"/>"),
            )
        } else {
            BASE.replace("<AdaptationSet ", &format!("<AdaptationSet {name}=\"1\" "))
        };
        if !reports_or_holds(&xml, name) {
            missing.push(name.clone());
        }
    }
    assert!(
        missing.is_empty(),
        "schema attributes dropped without a report: {missing:?}"
    );
}
