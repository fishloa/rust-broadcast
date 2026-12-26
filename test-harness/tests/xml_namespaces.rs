//! Every XML reader of the workspace costs memory and work in proportion to
//! the length of the document, however its namespaces are declared (#5214).

use std::fmt::Write as _;

use broadcast_common::xml_chars::XmlLimits;
use broadcast_core::{ParseWith, Profile};
use test_harness::growth::assert_linear;

#[global_allocator]
static ALLOC: test_alloc::ProcessProfile = test_alloc::ProcessProfile::new();

const SMALL: usize = 32 << 10;
const GROWTH: usize = 4;
const GROWTH_LIMIT: usize = 6;
/// Bytes a reader that copies namespace text into its result may cost for each
/// byte of document, whatever the length.
const KEPT_LIMIT: usize = 512;
const PREFIXES: usize = 100;
const LEVELS: usize = 8;
const ATTRIBUTES: usize = 200;

struct Host {
    open: &'static str,
    inside: &'static str,
    close: &'static str,
}

#[derive(Debug, Clone, Copy)]
enum Shape {
    OneLongUri,
    ManyLongUris,
    ManyLongPrefixes,
    ManyShortPrefixes,
    RedeclaredAtEveryLevel,
    RedeclaredByEverySibling,
    Attributes,
    ManyAttributes,
    LongDefault,
}

const SHAPES: [Shape; 9] = [
    Shape::OneLongUri,
    Shape::ManyLongUris,
    Shape::ManyLongPrefixes,
    Shape::ManyShortPrefixes,
    Shape::RedeclaredAtEveryLevel,
    Shape::RedeclaredByEverySibling,
    Shape::Attributes,
    Shape::ManyAttributes,
    Shape::LongDefault,
];

fn fill(doc: &mut String, bytes: usize, mut name: impl FnMut(&mut String, usize)) {
    let end = doc.len() + bytes;
    let mut index = 0;
    while doc.len() < end {
        name(doc, index);
        index += 1;
    }
}

fn document(host: &Host, shape: Shape, bytes: usize) -> String {
    let half = bytes / 2;
    let share = "u".repeat(half / PREFIXES);
    let long = "u".repeat(half);
    let mut doc = String::from(host.open);
    match shape {
        Shape::OneLongUri | Shape::Attributes | Shape::ManyAttributes => {
            write!(doc, " xmlns:x=\"{long}\"").unwrap();
        }
        Shape::ManyLongUris => {
            for i in 0..PREFIXES {
                write!(doc, " xmlns:x{i}=\"{share}{i:03}\"").unwrap();
            }
        }
        Shape::ManyLongPrefixes => {
            for i in 0..PREFIXES {
                write!(doc, " xmlns:{share}{i:03}=\"u{i}\"").unwrap();
            }
            doc.push_str(" xmlns:x=\"u0\"");
        }
        Shape::ManyShortPrefixes => {
            for i in 0..PREFIXES {
                write!(doc, " xmlns:x{i}=\"u{i}\"").unwrap();
            }
        }
        Shape::RedeclaredAtEveryLevel | Shape::RedeclaredByEverySibling | Shape::LongDefault => {}
    }
    doc.push('>');
    doc.push_str(host.inside);
    match shape {
        Shape::OneLongUri | Shape::ManyLongPrefixes => {
            fill(&mut doc, half, |d, _| d.push_str("<x:a/>"));
        }
        Shape::ManyLongUris | Shape::ManyShortPrefixes => {
            fill(&mut doc, half, |d, i| {
                write!(d, "<x{}:a/>", i % PREFIXES).unwrap();
            });
        }
        Shape::Attributes => {
            fill(&mut doc, half, |d, _| {
                d.push_str("<x:a x:b=\"\" x:c=\"\" x:d=\"\"/>");
            });
        }
        Shape::ManyAttributes => {
            fill(&mut doc, half, |d, _| {
                d.push_str("<x:a");
                for i in 0..ATTRIBUTES {
                    write!(d, " x:a{i}=\"\"").unwrap();
                }
                d.push_str("/>");
            });
        }
        Shape::LongDefault => {
            write!(doc, "<q xmlns=\"{long}\">").unwrap();
            fill(&mut doc, half, |d, _| d.push_str("<a/>"));
            doc.push_str("</q>");
        }
        Shape::RedeclaredAtEveryLevel => {
            let uri = "u".repeat(half / LEVELS);
            for level in 0..LEVELS {
                write!(doc, "<x:a xmlns:x=\"{uri}{level}\">").unwrap();
                fill(&mut doc, half / LEVELS, |d, _| d.push_str("<x:b/>"));
            }
            for _ in 0..LEVELS {
                doc.push_str("</x:a>");
            }
        }
        Shape::RedeclaredByEverySibling => {
            fill(&mut doc, bytes, |d, i| {
                write!(d, "<x:a xmlns:x=\"u{i}\"/>").unwrap();
            });
        }
    }
    doc.push_str(host.close);
    doc
}

/// The document parsed (`true`), or was refused by the namespace bound.
fn costs_follow_length(name: &str, host: &Host, parse: impl Fn(&str) -> bool, keeps_uris: bool) {
    for shape in SHAPES {
        let mut refused = false;
        let [small, large] = [SMALL, SMALL * GROWTH].map(|bytes| {
            let doc = document(host, shape, bytes);
            ALLOC.set_armed(true);
            let (cost, parsed) = ALLOC.measure(|| parse(&doc));
            ALLOC.set_armed(false);
            assert!(
                parsed || keeps_uris,
                "{name} {shape:?}: the document was refused"
            );
            println!("{name} {shape:?} {}: {cost:?} parsed {parsed}", doc.len());
            refused |= !parsed;
            if keeps_uris {
                for (what, bytes) in [("bytes allocated", cost.bytes), ("peak", cost.peak)] {
                    assert!(
                        bytes <= doc.len() * KEPT_LIMIT,
                        "{name} {shape:?}: {} bytes of document took {bytes} {what}",
                        doc.len()
                    );
                }
            }
            cost
        });
        for (what, small, large) in [
            ("bytes allocated", small.bytes, large.bytes),
            ("peak", small.peak, large.peak),
        ] {
            assert!(
                keeps_uris || large <= small * GROWTH_LIMIT,
                "{name} {shape:?}: {GROWTH}x the document took {small} -> {large} {what}"
            );
        }
        // A refused document costs the copies up to the bound, which `KEPT_LIMIT` holds to its
        // length; at 2 MB they are 128 MB of fresh pages, and paging is not linear.
        if refused {
            continue;
        }
        assert_linear(
            &format!("{name} {shape:?}"),
            SMALL / GROWTH,
            |bytes| document(host, shape, bytes),
            |doc| {
                parse(&doc);
            },
        );
    }
}

fn only_the_namespace_bound(limit: &broadcast_core::error::LimitExceeded) -> bool {
    assert_eq!(limit.what, "namespace_bytes", "{limit}");
    false
}

#[test]
fn every_xml_reader_costs_in_proportion_to_the_document() {
    let xml = XmlLimits::for_profile(Profile::Headend);

    let dash = broadcast_dash::limits::Limits::for_profile(Profile::Headend);
    costs_follow_length(
        "dash",
        &Host {
            open: r#"<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="static" mediaPresentationDuration="PT10S" minBufferTime="PT2S" profiles="p""#,
            inside: "<Period>",
            close: r#"<AdaptationSet mimeType="video/mp4"><Representation id="1" bandwidth="1"><BaseURL>a.mp4</BaseURL></Representation></AdaptationSet></Period></MPD>"#,
        },
        |doc| {
            broadcast_dash::Mpd::parse_with(doc.as_bytes(), &dash)
                .map(|_| true)
                .unwrap()
        },
        false,
    );

    let smooth = broadcast_smooth::SmoothLimits::for_profile(Profile::Headend);
    costs_follow_length(
        "smooth",
        &Host {
            open: r#"<SmoothStreamingMedia MajorVersion="2" MinorVersion="0" Duration="10""#,
            inside: "",
            close: "</SmoothStreamingMedia>",
        },
        |doc| {
            broadcast_smooth::SmoothManifest::parse(doc, smooth.clone())
                .map(|_| true)
                .unwrap()
        },
        false,
    );

    costs_follow_length(
        "mabr",
        &Host {
            open: r#"<MulticastGatewayConfiguration xmlns="urn:dvb:metadata:MulticastSessionConfiguration:2024" schemaVersion="2""#,
            inside: "",
            close: "</MulticastGatewayConfiguration>",
        },
        |doc| {
            dvb_mabr::MulticastGatewayConfiguration::parse_str(doc, xml)
                .map(|_| true)
                .unwrap()
        },
        false,
    );

    let cpix = broadcast_cpix::Limits::for_profile(Profile::Headend);
    costs_follow_length(
        "cpix",
        &Host {
            open: r#"<CPIX xmlns="urn:dashif:org:cpix""#,
            inside: r#"<ContentKeyUsageRuleList><ContentKeyUsageRule kid="0fc0ab4c-1c3e-4e5b-8b57-6f1c3a7e9d01">"#,
            close: "</ContentKeyUsageRule></ContentKeyUsageRuleList></CPIX>",
        },
        |doc| match broadcast_cpix::parse_str(doc, &cpix) {
            Ok(_) => true,
            Err(broadcast_cpix::Error::Xml(broadcast_common::xml::XmlError::Limit(e))) => {
                only_the_namespace_bound(&e)
            }
            Err(e) => panic!("{e}"),
        },
        true,
    );

    costs_follow_length(
        "ttml",
        &Host {
            open: r#"<tt xmlns="http://www.w3.org/ns/ttml""#,
            inside: "<body><div>",
            close: "</div></body></tt>",
        },
        |doc| match ttml_subtitle::Document::parse_str(doc, xml) {
            Ok(_) => true,
            Err(ttml_subtitle::Error::TooLarge(e)) => only_the_namespace_bound(&e),
            Err(e) => panic!("{e}"),
        },
        true,
    );
}
