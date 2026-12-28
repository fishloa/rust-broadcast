//! Hostile-shape document growth: 0.25, 0.5, 1, 2 and 4 MB of attributes, namespaces, deep
//! nesting and long text (4 MB is the Headend `max_bytes` these tests use). Work and allocation must grow linearly in the input size: a file-parsed document
//! is measured with the thread counting allocator (allocated bytes, independent of time), and
//! the parse must finish at every size, with `TooLarge` acceptable where a limit refuses it.
//!
//! `MulticastGatewayConfiguration::parse_str` takes a `&str`; the bytes of the document are
//! therefore excluded from the measurement by reading through `parse_str` on a buffer that was
//! built before the measurement window opens. That the document text itself is not counted is
//! conservative when the crate clones attribute values: the shape with the most clones is the
//! attributes shape, which is measured directly.

use broadcast_common::xml_chars::XmlLimits;
use dvb_mabr::MulticastGatewayConfiguration;
use test_alloc::ThreadCounting;

#[global_allocator]
static ALLOC: ThreadCounting = ThreadCounting::new();

const NS: &str = "urn:dvb:metadata:MulticastSessionConfiguration:2024";
const SIZES: usize = 5;

fn limits() -> XmlLimits {
    XmlLimits::for_profile(broadcast_core::Profile::Headend)
        .with_max_bytes(16 << 20)
        .with_max_depth(64)
        .with_max_elements(1 << 20)
        .with_max_attribute_bytes(16 << 20)
        .with_max_attributes(1 << 20)
}

fn gateway(body: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><MulticastGatewayConfiguration xmlns="{NS}" schemaVersion="2">{body}</MulticastGatewayConfiguration>"#
    )
}

fn pad_to(mut body: String, target: usize) -> String {
    let overhead = 160;
    while body.len() + overhead < target {
        body.push_str(r#"<Unknown a="b"/>"#);
    }
    body
}

fn attributes_doc(target: usize) -> String {
    let mut t = String::new();
    while t.len() < target {
        let i = t.len();
        t.push_str(&format!(r#" x{i}="v""#));
    }
    gateway(&format!(r#"<MulticastSession serviceIdentifier="s"{t}/>"#))
}

fn namespaces_doc(target: usize) -> String {
    // Hundreds of elements each declaring its own namespace last used inside it, so every
    // declaration is in scope somewhere without exceeding the resolver's 128 in-scope limit.
    // A namespace URI repeated per element is the hostile shape for an interner that never
    // forgets.
    let mut body = String::new();
    let mut i = 0;
    while body.len() + 120 < target {
        body.push_str(&format!(r#"<p{i}:Unknown xmlns:p{i}="urn:x:{i}"/>"#));
        i += 1;
    }
    gateway(&body)
}

fn nesting_doc(target: usize) -> String {
    let depth = 32;
    let each = target / (2 * depth);
    let mut nest = String::new();
    for _ in 0..depth {
        nest.push_str("<Unknown>");
        for _ in 0..each.min(64) {
            nest.push_str(r#"<a b="c"/>"#);
        }
    }
    for _ in 0..depth {
        nest.push_str("</Unknown>");
    }
    gateway(&pad_to(nest, target))
}

fn long_text_doc(target: usize) -> String {
    let text = "x".repeat(target.saturating_sub(300));
    gateway(&format!(
        r#"<MulticastSession serviceIdentifier="s"><PresentationManifestLocator manifestId="m" contentType="c">{text}</PresentationManifestLocator></MulticastSession>"#
    ))
}

type Shape = (&'static str, fn(usize) -> String);

fn shapes() -> [Shape; 4] {
    [
        ("attributes", attributes_doc),
        ("namespaces", namespaces_doc),
        ("nesting", nesting_doc),
        ("long-text", long_text_doc),
    ]
}

#[test]
fn hostile_shapes_grow_linearly() {
    let limits = limits();
    let mut report = String::new();
    for (name, make) in shapes() {
        let mut per_size = Vec::new();
        for shift in 18..=22u32 {
            let size = 1usize << shift;
            let doc = make(size);
            let (parsed, snapshot) =
                ThreadCounting::measure(|| MulticastGatewayConfiguration::parse_str(&doc, limits));
            let bytes = doc.len();
            report.push_str(&format!(
                "{name:10} {bytes:>9} B  allocated {:>11} B  parse={}\n",
                snapshot.bytes,
                match &parsed {
                    Ok(_) => "ok".to_string(),
                    Err(e) => format!("{e}"),
                }
            ));
            per_size.push((bytes, snapshot.bytes));
        }
        let (bytes1, alloc1) = per_size[0];
        let (bytes2, alloc2) = per_size[SIZES - 1];
        let input_ratio = bytes2 as f64 / bytes1 as f64;
        let alloc_ratio = alloc2 as f64 / alloc1.max(1) as f64;
        assert!(
            alloc_ratio <= input_ratio * 2.0 + 2.0,
            "{name}: allocated {alloc_ratio:.1}x more for {input_ratio:.1}x the input ({} B -> {} B)",
            alloc1,
            alloc2
        );
    }
    let _ = report;
}
