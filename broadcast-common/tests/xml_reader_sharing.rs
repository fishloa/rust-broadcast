#![cfg(feature = "xml")]

//! `ScopedReader` reads each namespace declaration once, however many names
//! are in its scope (#5214), and resolves names as `NsReader` does.

use broadcast_common::xml_chars::{XmlCharError, namespace_of};
use broadcast_common::xml_reader::ScopedReader;
use quick_xml::NsReader;
use quick_xml::events::Event;

#[global_allocator]
static ALLOC: test_alloc::ThreadCounting = test_alloc::ThreadCounting::new();

const URI_LEN: usize = 50_000;

fn resolve_all(xml: &str) -> usize {
    let mut reader = ScopedReader::new(xml);
    let mut names = 0;
    loop {
        match reader.read_event().unwrap() {
            Event::Start(e) | Event::Empty(e) => {
                let ns = reader.element_namespace(&e).unwrap();
                let attributes = reader.attributes(&e, str::to_owned, |_, _| Ok(())).unwrap();
                assert_eq!(ns.unwrap().len(), URI_LEN);
                assert_eq!(reader.scope().len(), 1);
                names += 1 + attributes.len();
            }
            Event::Eof => return names,
            _ => {}
        }
    }
}

#[test]
fn a_long_declaration_is_not_copied_for_each_name() {
    let uri = "u".repeat(URI_LEN);
    let xml = format!(
        "<x:r xmlns:x=\"{uri}\">{}</x:r>",
        "<x:a x:b=\"\"/>".repeat(1000)
    );
    let (names, cost) = test_alloc::ThreadCounting::measure(|| resolve_all(&xml));
    assert_eq!(names, 2001);
    assert!(
        cost.bytes < 16 * xml.len(),
        "{} bytes allocated for a document of {}",
        cost.bytes,
        xml.len()
    );
}

const SCOPES: &str = r#"<r xmlns="urn:d" xmlns:a="urn:1" xmlns:b="urn:x&amp;y" a:p="" q="" xml:lang="en">
<a:c xmlns:a="urn:2" a:p=""><a:d xmlns="" xmlns:e="urn:3"><n/><e:f b:g=""/></a:d><n a:p=""/></a:c>
<a:c/><b:h xmlns:b="urn:4"/><b:h/><k xmlns="urn:5"><l/></k><l/></r>"#;

#[test]
fn names_resolve_as_quick_xml_resolves_them() {
    let mut scoped = ScopedReader::new(SCOPES);
    let mut plain = NsReader::from_str(SCOPES);
    let mut seen = 0;
    loop {
        let ours = scoped.read_event().unwrap();
        let theirs = plain.read_event().unwrap();
        assert_eq!(ours, theirs);
        let (Event::Start(e) | Event::Empty(e)) = &ours else {
            if ours == Event::Eof {
                break;
            }
            continue;
        };
        seen += 1;
        let expected = namespace_of(plain.resolver().resolve_element(e.name()).0).unwrap();
        assert_eq!(
            scoped.element_namespace(e).unwrap().as_deref(),
            expected.as_deref(),
            "{e:?}"
        );
        let expected =
            broadcast_common::xml_chars::read_attributes(&plain, e, str::to_owned).unwrap();
        let ours = scoped.attributes(e, str::to_owned, |_, _| Ok(())).unwrap();
        assert_eq!(ours.len(), expected.len());
        for (ours, expected) in ours.iter().zip(&expected) {
            assert_eq!(ours.namespace.as_deref(), expected.namespace.as_deref());
            assert_eq!((&ours.name, &ours.value), (&expected.name, &expected.value));
        }
    }
    assert_eq!(seen, 12);
}

#[test]
fn the_scope_lists_the_innermost_binding_of_each_prefix() {
    let mut reader = ScopedReader::new(SCOPES);
    let mut scopes = Vec::new();
    loop {
        match reader.read_event().unwrap() {
            Event::Start(e) | Event::Empty(e) => {
                let scope: Vec<String> = reader
                    .scope()
                    .iter()
                    .map(|b| format!("{}={}", b.prefix, b.uri))
                    .collect();
                scopes.push(format!("{} {}", e.name().as_ref(), scope.join(" ")));
            }
            Event::Eof => break,
            _ => {}
        }
    }
    assert_eq!(
        scopes,
        [
            "r a=urn:1 b=urn:x&y",
            "a:c a=urn:2 b=urn:x&y",
            "a:d e=urn:3 a=urn:2 b=urn:x&y",
            "n e=urn:3 a=urn:2 b=urn:x&y",
            "e:f e=urn:3 a=urn:2 b=urn:x&y",
            "n a=urn:2 b=urn:x&y",
            "a:c a=urn:1 b=urn:x&y",
            "b:h b=urn:4 a=urn:1",
            "b:h a=urn:1 b=urn:x&y",
            "k a=urn:1 b=urn:x&y",
            "l a=urn:1 b=urn:x&y",
            "l a=urn:1 b=urn:x&y",
        ]
    );
}

#[test]
fn a_bad_declaration_fails_only_the_names_that_use_it() {
    let mut reader = ScopedReader::new("<r xmlns:x=\"a&#1;\"><b/><x:c/></r>");
    let mut outcomes = Vec::new();
    loop {
        match reader.read_event().unwrap() {
            Event::Start(e) | Event::Empty(e) => outcomes.push(reader.element_namespace(&e)),
            Event::Eof => break,
            _ => {}
        }
    }
    assert_eq!(outcomes, [Ok(None), Ok(None), Err(XmlCharError::BadChar)]);
}

#[test]
fn elements_that_declare_nothing_share_one_scope_list() {
    let mut reader =
        ScopedReader::new("<r xmlns:x=\"u\"><a/><b><c/></b><d xmlns:y=\"v\"/><e/></r>");
    let mut scopes = Vec::new();
    loop {
        match reader.read_event().unwrap() {
            Event::Start(_) | Event::Empty(_) => scopes.push(reader.scope()),
            Event::Eof => break,
            _ => {}
        }
    }
    let [r, a, b, c, d, e] = scopes.try_into().unwrap();
    for same in [&a, &b, &c] {
        assert!(std::sync::Arc::ptr_eq(&r, same));
    }
    assert_eq!((d.len(), e.len()), (2, 1));
}
