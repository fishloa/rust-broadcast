//! A namespace-resolving `quick-xml` reader whose work and memory stay
//! proportional to the document.
//!
//! `quick-xml` resolves a name to the text of its namespace declaration, so a
//! caller that owns or checks that text pays the length of the URI again for
//! every element and attribute: one long declaration and many small elements
//! cost the product of the two. [`ScopedReader`] normalizes and checks each
//! declaration once, where it is written, and hands out shared references to
//! the result.

use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;
use std::collections::HashSet;

use quick_xml::NsReader;
use quick_xml::events::{BytesStart, Event};
use quick_xml::name::{Prefix, PrefixDeclaration, QName, ResolveResult};

use crate::xml_chars::{XmlCharError, message_at, namespace_of, normalized_uri, walk_attributes};

/// One attribute of a start tag, namespace declarations excluded.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ScopedAttribute {
    /// Resolved namespace URI, shared with every other name of its
    /// declaration; `None` for an unprefixed attribute (which is never in the
    /// default namespace).
    pub namespace: Option<Arc<str>>,
    /// Local name.
    pub name: String,
    /// Normalized, unescaped value, every character inside the `Char`
    /// production.
    pub value: String,
}

/// One prefix bound to a namespace, as [`ScopedReader::scope`] lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct PrefixBinding {
    /// The prefix, without the `:`.
    pub prefix: Arc<str>,
    /// The normalized namespace URI. Two bindings and names of one reader with
    /// equal URIs share one allocation, so [`Arc::ptr_eq`] compares them
    /// without reading the text.
    pub uri: Arc<str>,
}

#[derive(Debug)]
struct Declared {
    level: u16,
    prefix: Option<Arc<str>>,
    uri: Result<Arc<str>, XmlCharError>,
}

#[derive(Debug, Default)]
struct Interner(HashSet<Arc<str>>);

impl Interner {
    fn intern(&mut self, text: &str) -> Arc<str> {
        if let Some(known) = self.0.get(text) {
            return known.clone();
        }
        let shared: Arc<str> = Arc::from(text);
        self.0.insert(shared.clone());
        shared
    }
}

/// A pull reader over a document held in memory, resolving names against the
/// namespace declarations in scope.
#[derive(Debug)]
pub struct ScopedReader<'a> {
    reader: NsReader<&'a [u8]>,
    declared: Vec<Declared>,
    interner: Interner,
    scope: Option<Arc<[PrefixBinding]>>,
}

impl<'a> ScopedReader<'a> {
    /// A reader at the start of `xml`.
    #[must_use]
    pub fn new(xml: &'a str) -> Self {
        Self {
            reader: NsReader::from_str(xml),
            declared: Vec::new(),
            interner: Interner::default(),
            scope: None,
        }
    }

    /// The byte offset the reader has reached.
    #[must_use]
    pub fn position(&self) -> u64 {
        self.reader.buffer_position()
    }

    /// `message` followed by [`position`](Self::position), as
    /// [`message_at`] writes it.
    #[must_use]
    pub fn message_at(&self, message: &str) -> String {
        message_at(&self.reader, message)
    }

    /// The next event.
    ///
    /// # Errors
    /// [`XmlCharError::Reader`] when quick-xml refuses the document.
    pub fn read_event(&mut self) -> Result<Event<'a>, XmlCharError> {
        let event = self
            .reader
            .read_event()
            .map_err(|e| XmlCharError::reader(crate::xml_error::describe_reader(&e)))?;
        if matches!(event, Event::Start(_) | Event::Empty(_)) {
            self.enter_element();
        }
        Ok(event)
    }

    fn enter_element(&mut self) {
        let resolver = self.reader.resolver();
        let level = resolver.level();
        let open = self.declared.partition_point(|d| d.level < level);
        let before = self.declared.len();
        self.declared.truncate(open);
        for (declaration, uri) in resolver.bindings_of(level) {
            self.declared.push(Declared {
                level,
                prefix: match declaration {
                    PrefixDeclaration::Default => None,
                    PrefixDeclaration::Named(prefix) => Some(self.interner.intern(prefix)),
                },
                uri: normalized_uri(uri.into_inner()).map(|uri| self.interner.intern(&uri)),
            });
        }
        if open != before || open != self.declared.len() {
            self.scope = None;
        }
    }

    /// The namespace of the element whose start tag [`read_event`](Self::read_event)
    /// returned last: `None` when it has none.
    ///
    /// # Errors
    /// [`XmlCharError::UnknownPrefix`] for an undeclared prefix,
    /// [`XmlCharError::BadChar`] or [`XmlCharError::Reader`] for a declaration
    /// whose value is not valid.
    pub fn element_namespace(
        &self,
        start: &BytesStart<'_>,
    ) -> Result<Option<Arc<str>>, XmlCharError> {
        let name = start.name();
        self.resolve(self.reader.resolver().resolve_element(name).0, name)
    }

    fn resolve(
        &self,
        result: ResolveResult<'_>,
        name: QName<'_>,
    ) -> Result<Option<Arc<str>>, XmlCharError> {
        if matches!(result, ResolveResult::Bound(_)) {
            let prefix = name.prefix().map(Prefix::into_inner);
            if let Some(declared) = self
                .declared
                .iter()
                .rev()
                .find(|d| d.prefix.as_deref() == prefix)
            {
                return declared.uri.clone().map(Some);
            }
        }
        namespace_of(result).map(|uri| uri.map(Arc::from))
    }

    /// The attributes of the start tag [`read_event`](Self::read_event)
    /// returned last, namespace declarations skipped, values normalized and
    /// validated against the `Char` production. `fail` turns a description into
    /// the caller's error; `admit(count, value)` runs on every attribute after
    /// it is normalized and before its characters are validated, `count` being
    /// its 1-based position.
    ///
    /// # Errors
    /// What `fail` or `admit` returns.
    pub fn attributes<E>(
        &self,
        start: &BytesStart<'_>,
        fail: impl Fn(&str) -> E,
        admit: impl FnMut(usize, &str) -> Result<(), E>,
    ) -> Result<Vec<ScopedAttribute>, E> {
        let resolver = self.reader.resolver();
        walk_attributes(start, &fail, admit, |key, value| {
            let (result, local) = resolver.resolve_attribute(key);
            Ok(ScopedAttribute {
                namespace: self
                    .resolve(result, key)
                    .map_err(|e| fail(&e.to_string()))?,
                name: local.into_inner().to_string(),
                value,
            })
        })
    }

    /// The prefixes in scope on the element whose start tag
    /// [`read_event`](Self::read_event) returned last, innermost first: its own
    /// declarations in document order, then each ancestor's that are not
    /// shadowed. The default namespace is not listed, nor is a declaration
    /// whose value is not valid. Elements that declare nothing share one list.
    pub fn scope(&mut self) -> Arc<[PrefixBinding]> {
        if let Some(scope) = &self.scope {
            return scope.clone();
        }
        let mut bindings: Vec<PrefixBinding> = Vec::new();
        for level in self.declared.chunk_by(|a, b| a.level == b.level).rev() {
            for declared in level {
                if let (Some(prefix), Ok(uri)) = (&declared.prefix, &declared.uri)
                    && !bindings.iter().any(|b| Arc::ptr_eq(&b.prefix, prefix))
                {
                    bindings.push(PrefixBinding {
                        prefix: prefix.clone(),
                        uri: uri.clone(),
                    });
                }
            }
        }
        let scope: Arc<[PrefixBinding]> = bindings.into();
        self.scope = Some(scope.clone());
        scope
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_to_error(xml: &str, steps: usize) -> Result<(), XmlCharError> {
        let mut reader = ScopedReader::new(xml);
        for _ in 0..steps {
            match reader.read_event() {
                Ok(Event::Eof) => return Ok(()),
                Ok(_) => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    #[test]
    fn a_document_over_quick_xml_nesting_limit_is_a_live_reader_error() {
        let depth = usize::from(u16::MAX) + 2;
        let xml = format!("{}<a/>{}", "<a>".repeat(depth), "</a>".repeat(depth));
        let err = read_to_error(&xml, depth + 1).expect_err("one level too deep");
        assert!(
            matches!(err, XmlCharError::Reader { ref message } if message.contains("65535")),
            "{err:?}"
        );
        let fresh = "<a/>".to_string();
        assert!(read_to_error(&fresh, 4).is_ok());
    }

    #[test]
    fn a_duplicate_namespace_declaration_is_a_live_reader_error() {
        let mut reader = ScopedReader::new(
            r#"<a xmlns="urn:1"><b xmlns:p="urn:2" xmlns:p="urn:3"/></a>"#,
        );
        assert!(matches!(reader.read_event(), Ok(Event::Start(_))));
        let err = reader.read_event().expect_err("duplicate xmlns:p");
        assert!(
            matches!(err, XmlCharError::Reader { ref message } if message.contains("duplicated")),
            "{err:?}"
        );
    }

    #[test]
    fn an_unqualified_name_resolves_to_unbound() {
        let mut reader = ScopedReader::new(r#"<a xml:lang="en"><b xmlns="urn:1"/></a>"#);
        let Ok(Event::Start(start)) = reader.read_event() else {
            panic!("start");
        };
        assert_eq!(reader.element_namespace(&start), Ok(None));
    }
}
