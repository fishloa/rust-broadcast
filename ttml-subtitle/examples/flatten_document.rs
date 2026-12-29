//! Resolve a TTML document into timed paragraphs with `flatten`, and read
//! its time expressions on the document's own timeline.
//!
//! `fixtures/subtitles/subs.ttml` styles its paragraphs through referenced
//! styles and places them in a region; `flatten` resolves both, and every
//! styling fact it cannot carry is returned as a `Finding`.
//!
//! Usage: `cargo run -p ttml-subtitle --example flatten_document`

use broadcast_common::bounded::{Limit, read_file_bounded_string};
use broadcast_common::xml_chars::XmlLimits;
use ttml_subtitle::Document;
use ttml_subtitle::flatten::{FlattenLimits, Flattened, flatten};
use ttml_subtitle::time::{TimeExpression, parse_time_expression};

const MAX_DOCUMENT_BYTES: usize = 64 << 20;

const DOCUMENT_LIMIT: Limit = Limit::new("TTML document", MAX_DOCUMENT_BYTES as u64);

const XML_LIMITS: XmlLimits = XmlLimits::for_profile(broadcast_core::Profile::Headend)
    .with_max_bytes(MAX_DOCUMENT_BYTES)
    .with_max_depth(128)
    .with_max_elements(2_000_000)
    .with_max_attribute_bytes(64 * 1024)
    .with_max_attributes(256);

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = test_fixtures::path("subtitles/subs.ttml");
    let xml = read_file_bounded_string(&path, DOCUMENT_LIMIT)?;
    let doc = Document::parse_str(&xml, XML_LIMITS)?;

    let ctx = doc.time_context();
    let first_begin = doc
        .tt
        .body
        .as_ref()
        .and_then(|body| body.divs.first())
        .and_then(|div| div.paragraphs.first())
        .and_then(|p| p.timing.begin.as_deref())
        .ok_or("no timed paragraph")?;
    let begin: TimeExpression = parse_time_expression(first_begin, &ctx)?;
    println!(
        "first begin {first_begin:?} = {} ns",
        begin.to_nanoseconds(&ctx)?
    );

    let flat: Flattened = flatten(
        &doc,
        FlattenLimits::for_profile(broadcast_core::Profile::Headend).with_max_style_depth(16),
    )?;
    for p in &flat.paragraphs {
        let lines: Vec<String> = p
            .lines
            .iter()
            .map(|runs| {
                runs.iter()
                    .map(|run| {
                        if run.italic {
                            format!("<i>{}</i>", run.text)
                        } else {
                            run.text.clone()
                        }
                    })
                    .collect()
            })
            .collect();
        let region = p.region.as_ref().and_then(|r| r.id.as_deref());
        println!(
            "{:>6} .. {:>6} ms  region {:?}  {}",
            p.begin_ns / 1_000_000,
            p.end_ns / 1_000_000,
            region,
            lines.join(" / ")
        );
    }
    for finding in &flat.findings {
        println!("not carried: {:?} x{}", finding.kind, finding.occurrences);
    }
    Ok(())
}
