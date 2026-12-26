//! `flatten` and `Document::to_xml` cost memory and work in proportion to the
//! document and to what they return (#5233).

use std::fmt::Write as _;

use broadcast_common::xml_chars::XmlLimits;
use broadcast_core::Profile;
use test_harness::growth::assert_linear;
use ttml_subtitle::Document;
use ttml_subtitle::flatten::{FlattenLimits, Flattened, flatten};

#[global_allocator]
static ALLOC: test_alloc::ProcessProfile = test_alloc::ProcessProfile::new();

const SMALL: usize = 32 << 10;
const GROWTH: usize = 4;
const GROWTH_LIMIT: usize = 6;
/// Bytes allocated for each byte of document and result, whatever the length.
const PER_BYTE: usize = 64;

fn parse(xml: &str) -> Document {
    let limits = XmlLimits::for_profile(Profile::Headend)
        .with_max_attribute_bytes(xml.len())
        .with_max_namespace_ratio(usize::MAX);
    Document::parse_str(xml, limits).unwrap_or_else(|e| panic!("{e}"))
}

#[derive(Debug, Clone, Copy)]
enum Inherited {
    Region,
    RegionNoParagraphReturns,
    DanglingRegion,
    RegionStyles,
    Origin,
    Ruby,
}

const INHERITED: [Inherited; 6] = [
    Inherited::Region,
    Inherited::RegionNoParagraphReturns,
    Inherited::DanglingRegion,
    Inherited::RegionStyles,
    Inherited::Origin,
    Inherited::Ruby,
];

/// One long value near the root and many short elements that inherit it.
fn inheriting(shape: Inherited, bytes: usize) -> String {
    let long = "r".repeat(bytes / 2);
    let mut doc = String::from(
        r#"<tt xmlns="http://www.w3.org/ns/ttml" xmlns:tts="http://www.w3.org/ns/ttml#styling"><head>"#,
    );
    let mut region = "r";
    let mut value = String::new();
    let mut end = r#" end="1s""#;
    match shape {
        Inherited::Region => region = &long[..8],
        Inherited::RegionNoParagraphReturns => {
            region = &long;
            end = "";
        }
        Inherited::DanglingRegion => {}
        Inherited::RegionStyles => {
            doc.push_str(r#"<styling><style xml:id="a" tts:color="red"/></styling>"#);
            value = format!(r#" style="{}""#, "a ".repeat(bytes / 4));
        }
        Inherited::Origin => value = format!(r#" tts:origin="{long}" tts:extent="{long}""#),
        Inherited::Ruby => value = format!(r#" tts:ruby="{long}""#),
    }
    write!(
        doc,
        r#"<layout><region xml:id="{region}"{value}/></layout></head>"#
    )
    .unwrap();
    let named = match shape {
        Inherited::DanglingRegion => long.as_str(),
        _ => region,
    };
    write!(doc, r#"<body region="{named}"><div>"#).unwrap();
    let whole = doc.len() + bytes / 2;
    while doc.len() < whole {
        write!(doc, "<p{end}>t<span>u</span></p>").unwrap();
    }
    doc.push_str("</div></body></tt>");
    doc
}

fn flattened(doc: &Document) -> Flattened {
    flatten(doc, FlattenLimits::for_profile(Profile::Headend)).unwrap()
}

fn assert_proportional_memory(
    what: &str,
    document: impl Fn(usize) -> String,
    work: impl Fn(&mut Document) -> usize,
) {
    let [small, large] = [SMALL, SMALL * GROWTH].map(|bytes| {
        let xml = document(bytes);
        let mut doc = parse(&xml);
        ALLOC.set_armed(true);
        let (cost, returned) = ALLOC.measure(|| work(&mut doc));
        ALLOC.set_armed(false);
        println!("{what} {}: {cost:?} returned {returned}", xml.len());
        assert!(
            cost.bytes <= (xml.len() + returned) * PER_BYTE,
            "{what}: {} bytes allocated for a document of {} and a result of {returned}",
            cost.bytes,
            xml.len()
        );
        cost.bytes
    });
    assert!(
        large <= small.max(SMALL) * GROWTH_LIMIT,
        "{what}: {GROWTH}x the document took {small} -> {large} bytes"
    );
}

fn assert_proportional(
    what: &str,
    document: impl Fn(usize) -> String,
    work: impl Fn(&mut Document) -> usize,
) {
    assert_proportional_memory(what, &document, &work);
    assert_linear(
        what,
        SMALL / GROWTH,
        |bytes| parse(&document(bytes)),
        |mut doc| {
            work(&mut doc);
        },
    );
}

#[derive(Debug, Clone, Copy)]
enum Bound {
    PrefixReboundBySiblings,
    PrefixPerSibling,
    PrefixReboundOnce,
    LongDefault,
    Attributes,
}

const BOUND: [Bound; 4] = [
    Bound::PrefixReboundBySiblings,
    Bound::PrefixPerSibling,
    Bound::PrefixReboundOnce,
    Bound::Attributes,
];

fn binding(shape: Bound, bytes: usize) -> String {
    let mut doc = String::from(r#"<tt xmlns="http://www.w3.org/ns/ttml" xmlns:x="urn:x"><body>"#);
    let long = "u".repeat(bytes / 2);
    if matches!(shape, Bound::LongDefault) {
        write!(doc, r#"<q xmlns="{long}">"#).unwrap();
    }
    let body = match shape {
        Bound::LongDefault => bytes / 2,
        _ => bytes,
    };
    let whole = doc.len() + body;
    let mut i = 0;
    while doc.len() < whole {
        i += 1;
        match shape {
            Bound::PrefixReboundBySiblings => write!(doc, r#"<v:a xmlns:v="urn:{i}" v:b=""/>"#),
            Bound::PrefixPerSibling => write!(doc, r#"<v{i}:a xmlns:v{i}="urn:{i}" v{i}:b=""/>"#),
            Bound::PrefixReboundOnce if i == 1 => write!(doc, r#"<v xmlns:x="urn:y" x:a=""/>"#),
            Bound::PrefixReboundOnce => write!(doc, r#"<v x:a=""/>"#),
            Bound::LongDefault => write!(doc, "<a/>"),
            Bound::Attributes => {
                doc.push_str("<x:a");
                for n in 0..200 {
                    write!(doc, " x:a{n}=\"\"").unwrap();
                }
                write!(doc, "/>")
            }
        }
        .unwrap();
    }
    if matches!(shape, Bound::LongDefault) {
        doc.push_str("</q>");
    }
    doc.push_str("</body></tt>");
    doc
}

#[test]
fn flatten_and_the_writer_cost_in_proportion_to_the_document() {
    for shape in INHERITED {
        assert_proportional(
            &format!("flatten {shape:?}"),
            |bytes| inheriting(shape, bytes),
            |doc| {
                let flat = flattened(doc);
                flat.paragraphs.len() * size_of::<ttml_subtitle::flatten::Paragraph>()
            },
        );
    }
    for shape in BOUND {
        assert_proportional(
            &format!("write {shape:?}"),
            |bytes| binding(shape, bytes),
            |doc| doc.to_xml().unwrap().len(),
        );
    }
    a_long_default_namespace();
}

/// Every element owns its namespace, so with the ratio limit of [`parse`] off the document itself
/// grows with the square of its text, and so does reading it once: only what the writer allocates
/// is in proportion. With their own limits the profiles refuse such a document.
///
/// Not a test of its own: the allocator counts the whole process.
fn a_long_default_namespace() {
    assert_proportional_memory(
        "write LongDefault",
        |bytes| binding(Bound::LongDefault, bytes),
        |doc| doc.to_xml().unwrap().len(),
    );
    let xml = binding(Bound::LongDefault, SMALL * GROWTH);
    for profile in [Profile::Server, Profile::Headend] {
        let limits = XmlLimits::for_profile(profile).with_max_attribute_bytes(xml.len());
        assert!(Document::parse_str(&xml, limits).is_err(), "{profile:?}");
    }
}
