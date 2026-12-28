//! XML 1.0 character-data validation over `quick-xml` events.
//!
//! Every crate that reads XML through `quick-xml` decodes character data here,
//! so a text run, CDATA section or entity/character reference is validated the
//! same way in a modelled element, between elements, and inside a subtree the
//! parser skips. Decoding is quick-xml's (`BytesText::xml10_content`,
//! `BytesRef::resolve_char_ref`, `escape::resolve_predefined_entity`); this
//! module enforces the XML 1.0 §2.2 `Char` production on the result.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use alloc::borrow::Cow;
use broadcast_core::error::LimitExceeded;
use quick_xml::NsReader;
use quick_xml::Writer;
use quick_xml::XmlVersion;
use quick_xml::escape::resolve_predefined_entity;
use quick_xml::events::attributes::Attribute;
use quick_xml::events::{BytesDecl, BytesEnd, BytesStart, BytesText, Event};
use quick_xml::name::{QName, ResolveResult};

/// The default namespace declaration attribute name.
const XMLNS: &str = "xmlns";

/// Message for a character outside the XML 1.0 §2.2 `Char` production.
pub const BAD_CHAR: &str = "character not allowed in XML 1.0 (Char production, §2.2)";

/// Why [`char_data`], [`namespace_of`] or [`read_event`] refused part of a
/// document.
///
/// A caller matches the failure kind instead of parsing the description the
/// pull parsers put in their own error.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum XmlCharError {
    /// A character outside the XML 1.0 §2.2 `Char` production.
    #[error("{}", BAD_CHAR)]
    BadChar,
    /// A reference to an entity that is neither predefined nor declared (no
    /// document may declare one: DOCTYPE is refused).
    #[error("undefined entity reference &{name};")]
    #[non_exhaustive]
    UndefinedEntity {
        /// The entity name, without the `&` and `;`.
        name: String,
    },
    /// An element or attribute name with a namespace prefix that is never
    /// declared.
    #[error("unknown namespace prefix '{prefix}'")]
    #[non_exhaustive]
    UnknownPrefix {
        /// The prefix, without the `:`.
        prefix: String,
    },
    /// quick-xml's own lexer refused the bytes (malformed markup, an invalid
    /// character reference, an encoding error).
    #[error("{message}")]
    #[non_exhaustive]
    Reader {
        /// The reader's description of the fault.
        message: String,
    },
}

impl XmlCharError {
    /// Builds [`Self::Reader`].
    #[must_use]
    pub fn reader(message: String) -> Self {
        Self::Reader { message }
    }
}

/// XML 1.0 §2.2 `Char` production ranges.
const CHAR_RANGE_1_START: char = '\u{20}';
const CHAR_RANGE_1_END: char = '\u{D7FF}';
const CHAR_RANGE_2_START: char = '\u{E000}';
const CHAR_RANGE_2_END: char = '\u{FFFD}';
const CHAR_RANGE_3_START: char = '\u{10000}';
const CHAR_RANGE_3_END: char = '\u{10FFFF}';
/// Indentation width of the shared XML writer, in spaces.
const INDENT_SPACES: usize = 2;

/// XML 1.0 §2.2 `Char` production: the only characters a document may
/// contain, whether written literally or through a character reference.
pub fn is_xml_char(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n'
            | '\r'
            | CHAR_RANGE_1_START..=CHAR_RANGE_1_END
            | CHAR_RANGE_2_START..=CHAR_RANGE_2_END
            | CHAR_RANGE_3_START..=CHAR_RANGE_3_END
    )
}

/// `Ok(Some(text))` for a text run, CDATA section or entity/character
/// reference (references resolved); `Ok(None)` for every other event;
/// `Err` [`XmlCharError::UndefinedEntity`] for an undefined entity,
/// [`XmlCharError::Reader`] for an invalid character reference, and
/// [`XmlCharError::BadChar`] for a character outside the `Char` production.
pub fn char_data(event: &Event<'_>) -> Result<Option<String>, XmlCharError> {
    let content = match event {
        Event::Text(t) => t.xml10_content().into_owned(),
        Event::CData(c) => c.xml10_content().into_owned(),
        Event::GeneralRef(r) => match r.resolve_char_ref() {
            Ok(Some(c)) => c.to_string(),
            Ok(None) => match resolve_predefined_entity(r) {
                Some(s) => s.to_string(),
                None => {
                    return Err(XmlCharError::UndefinedEntity {
                        name: (**r).to_string(),
                    });
                }
            },
            Err(e) => {
                return Err(XmlCharError::Reader {
                    message: e.to_string(),
                });
            }
        },
        _ => return Ok(None),
    };
    if content.chars().all(is_xml_char) {
        Ok(Some(content))
    } else {
        Err(XmlCharError::BadChar)
    }
}

/// The namespace URI an element or attribute name resolved to: `None` when
/// unbound, `Err` [`XmlCharError::UnknownPrefix`] for an undeclared prefix.
///
/// The URI is the normalized value of its declaring attribute (Namespaces in
/// XML 1.0 §3): references resolved, whitespace normalized, and every
/// character in the `Char` production ([`XmlCharError::BadChar`] otherwise).
///
/// Every call reads and copies the whole URI. Called for each name of a
/// document, that costs the length of a declaration times the number of names
/// in its scope; read a document through
/// [`ScopedReader`](crate::xml_reader::ScopedReader) instead.
pub fn namespace_of(result: ResolveResult<'_>) -> Result<Option<String>, XmlCharError> {
    match result {
        ResolveResult::Unbound => Ok(None),
        ResolveResult::Bound(ns) => normalized_uri(ns.into_inner()).map(Some),
        ResolveResult::Unknown(prefix) => Err(XmlCharError::UnknownPrefix {
            prefix: prefix.to_string(),
        }),
    }
}

pub(crate) fn normalized_uri(raw: &str) -> Result<String, XmlCharError> {
    let declaration = Attribute {
        key: QName(XMLNS),
        value: Cow::Borrowed(raw),
    };
    let uri = declaration
        .normalized_value(XmlVersion::Implicit1_0)
        .map_err(|e| XmlCharError::reader(e.to_string()))?;
    if uri.chars().all(is_xml_char) {
        Ok(uri.into_owned())
    } else {
        Err(XmlCharError::BadChar)
    }
}

/// One attribute of a start tag, namespace declarations excluded.
#[derive(Debug)]
pub struct TagAttribute {
    /// Resolved namespace URI; `None` for an unprefixed attribute (which is
    /// never in the default namespace).
    pub namespace: Option<String>,
    /// Local name.
    pub name: String,
    /// Normalized, unescaped value, every character inside the `Char`
    /// production.
    pub value: String,
}

/// `message` followed by the reader's byte position, the text every XML error
/// of the pull parsers carries.
pub fn message_at(reader: &NsReader<&[u8]>, message: &str) -> String {
    format!("{message} at byte {}", reader.buffer_position())
}

/// The next event with its owned element-namespace resolution: the
/// namespace outcome is the [`namespace_of`] result, a reader failure is
/// [`XmlCharError::Reader`].
///
/// Copies the namespace URI for every element, as [`namespace_of`] does;
/// [`ScopedReader::read_event`](crate::xml_reader::ScopedReader::read_event)
/// does not.
pub fn read_event<'a>(
    reader: &mut NsReader<&'a [u8]>,
) -> Result<(Result<Option<String>, XmlCharError>, Event<'a>), XmlCharError> {
    match reader.read_resolved_event() {
        Ok((ns, event)) => Ok((namespace_of(ns), event)),
        Err(e) => Err(XmlCharError::Reader {
            message: crate::xml_error::describe_reader(&e),
        }),
    }
}

/// The attributes of a start tag with namespace declarations skipped, values
/// normalized and validated against the `Char` production, and each name
/// resolved against `reader`'s current namespace scope. `fail` turns a
/// description into the caller's error.
///
/// Copies the namespace URI for every prefixed attribute, as [`namespace_of`]
/// does; [`ScopedReader::attributes`](crate::xml_reader::ScopedReader::attributes)
/// does not.
pub fn read_attributes<E>(
    reader: &NsReader<&[u8]>,
    start: &BytesStart<'_>,
    fail: impl Fn(&str) -> E,
) -> Result<Vec<TagAttribute>, E> {
    read_attributes_checked(reader, start, fail, |_, _| Ok(()))
}

/// [`read_attributes`] with `admit(count, value)` run on every attribute after
/// it is normalized and before its characters are validated, so a caller can
/// enforce a count or size limit with its own error; `count` is the 1-based
/// position among the non-declaration attributes.
pub fn read_attributes_checked<E>(
    reader: &NsReader<&[u8]>,
    start: &BytesStart<'_>,
    fail: impl Fn(&str) -> E,
    admit: impl FnMut(usize, &str) -> Result<(), E>,
) -> Result<Vec<TagAttribute>, E> {
    let resolver = reader.resolver();
    walk_attributes(start, &fail, admit, |key, value| {
        let (ns, local) = resolver.resolve_attribute(key);
        Ok(TagAttribute {
            namespace: namespace_of(ns).map_err(|e| fail(&e.to_string()))?,
            name: local.into_inner().to_string(),
            value,
        })
    })
}

pub(crate) fn walk_attributes<T, E>(
    start: &BytesStart<'_>,
    fail: &impl Fn(&str) -> E,
    mut admit: impl FnMut(usize, &str) -> Result<(), E>,
    build: impl Fn(QName<'_>, String) -> Result<T, E>,
) -> Result<Vec<T>, E> {
    let mut out = Vec::new();
    for attr in start.attributes() {
        let attr = attr.map_err(|e| fail(&e.to_string()))?;
        let key: QName<'_> = attr.key;
        let is_declaration = match key.prefix() {
            None => key.as_ref() == XMLNS,
            Some(p) => p.is_xmlns(),
        };
        if is_declaration {
            continue;
        }
        let value = attr
            .normalized_value(XmlVersion::Implicit1_0)
            .map_err(|e| fail(&e.to_string()))?;
        admit(out.len() + 1, &value)?;
        if !value.chars().all(is_xml_char) {
            return Err(fail(BAD_CHAR));
        }
        out.push(build(key, value.into_owned())?);
    }
    Ok(out)
}

/// Every profile: the old Headend document ceiling, 128 MiB, kept as one
/// hostile-input bound (#4809).
const XML_MAX_BYTES: usize = 128 << 20;

/// Embedded: a shallow document. Provisional until measured (#4834): an XML document path would exercise it.
const XML_MAX_DEPTH_EMBEDDED: usize = 16;
/// Device: the depth a DASH MPD reaches.
const XML_MAX_DEPTH_DEVICE: usize = 32;
/// Server: a deeply nested XML document from an unknown origin.
const XML_MAX_DEPTH_SERVER: usize = 64;
/// Headend: the deepest catalogue document.
const XML_MAX_DEPTH_HEADEND: usize = 128;

/// Embedded: few elements in a small document. Provisional until measured (#4834): an XML document path would exercise it.
const XML_MAX_ELEMENTS_EMBEDDED: usize = 1 << 12;
/// Device: the elements one manifest carries.
const XML_MAX_ELEMENTS_DEVICE: usize = 1 << 16;
/// Server: a multi-period manifest.
const XML_MAX_ELEMENTS_SERVER: usize = 1 << 20;
/// Headend: a whole multiplex's EPG.
const XML_MAX_ELEMENTS_HEADEND: usize = 4 << 20;

/// Every profile: the old Headend attribute ceiling, 4 MiB, a hostile-input bound (#4809).
const XML_MAX_ATTRIBUTE_BYTES: usize = 4 << 20;

/// Embedded: a small attribute set. Provisional until measured (#4834): an XML document path would exercise it.
const XML_MAX_ATTRIBUTES_EMBEDDED: usize = 16;
/// Device: the attributes one element carries.
const XML_MAX_ATTRIBUTES_DEVICE: usize = 64;
/// Server: an element with many extension attributes.
const XML_MAX_ATTRIBUTES_SERVER: usize = 256;
/// Headend: the widest element in a full EPG.
const XML_MAX_ATTRIBUTES_HEADEND: usize = 512;

/// Embedded: a document of nothing but `<a/>` (4 bytes) in a namespace of 128
/// bytes, twice the longest URI the DASH, Smooth, CPIX, TTML and MABR schemas
/// use.
const XML_MAX_NAMESPACE_RATIO_EMBEDDED: usize = 32;
/// Device, Server and Headend: the same document in a namespace of 256 bytes,
/// or a TTML document that keeps fifteen vendor declarations (about 100 bytes
/// each) with every 24-byte element or attribute.
const XML_MAX_NAMESPACE_RATIO: usize = 64;
/// Embedded: 1 MiB, what a TTML document of a few KB needs to keep fifteen
/// vendor declarations with each of 600 attributes; under 1% of the 256 MiB
/// memory budget.
const XML_NAMESPACE_FLOOR_EMBEDDED: usize = 1 << 20;
/// Device, Server and Headend: 4 MiB, the same for 2400 attributes, and no
/// more than one attribute value may already take.
const XML_NAMESPACE_FLOOR: usize = 4 << 20;

/// Hostile-input bounds for a document read from a server the caller does not
/// control. The caller supplies every number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct XmlLimits {
    /// Largest document, in bytes.
    pub max_bytes: usize,
    /// Deepest element nesting.
    pub max_depth: usize,
    /// Most elements (of any namespace) in one document.
    pub max_elements: usize,
    /// Longest single attribute value, in bytes.
    pub max_attribute_bytes: usize,
    /// Most attributes on one element.
    pub max_attributes: usize,
    /// Most bytes of namespace declarations copied into the result (URIs, and
    /// whole declarations where a reader keeps them), as a multiple of the
    /// document's length. A
    /// reader that owns the URI of every element and attribute would otherwise
    /// hold one long declaration once for each name in its scope.
    /// [`Self::namespace_floor_bytes`] is allowed however short the document.
    pub max_namespace_ratio: usize,
    /// Bytes of namespace declarations a document may always have copied into
    /// the result, so a short document that keeps many small declarations is
    /// not refused for a few hundred KB.
    pub namespace_floor_bytes: usize,
}

impl XmlLimits {
    /// The [`broadcast_core::Profile`] preset: every field is a documented constant of
    /// this module, replaceable through its `with_*` setter.
    #[must_use]
    pub const fn for_profile(profile: broadcast_core::Profile) -> Self {
        Self {
            max_bytes: XML_MAX_BYTES,
            max_depth: profile.select(
                XML_MAX_DEPTH_EMBEDDED,
                XML_MAX_DEPTH_DEVICE,
                XML_MAX_DEPTH_SERVER,
                XML_MAX_DEPTH_HEADEND,
            ),
            max_elements: profile.select(
                XML_MAX_ELEMENTS_EMBEDDED,
                XML_MAX_ELEMENTS_DEVICE,
                XML_MAX_ELEMENTS_SERVER,
                XML_MAX_ELEMENTS_HEADEND,
            ),
            max_attribute_bytes: XML_MAX_ATTRIBUTE_BYTES,
            max_attributes: profile.select(
                XML_MAX_ATTRIBUTES_EMBEDDED,
                XML_MAX_ATTRIBUTES_DEVICE,
                XML_MAX_ATTRIBUTES_SERVER,
                XML_MAX_ATTRIBUTES_HEADEND,
            ),
            max_namespace_ratio: profile.select(
                XML_MAX_NAMESPACE_RATIO_EMBEDDED,
                XML_MAX_NAMESPACE_RATIO,
                XML_MAX_NAMESPACE_RATIO,
                XML_MAX_NAMESPACE_RATIO,
            ),
            namespace_floor_bytes: profile.select(
                XML_NAMESPACE_FLOOR_EMBEDDED,
                XML_NAMESPACE_FLOOR,
                XML_NAMESPACE_FLOOR,
                XML_NAMESPACE_FLOOR,
            ),
        }
    }

    /// Replace [`Self::max_bytes`].
    #[must_use]
    pub const fn with_max_bytes(mut self, max_bytes: usize) -> Self {
        self.max_bytes = max_bytes;
        self
    }

    /// Replace [`Self::max_depth`].
    #[must_use]
    pub const fn with_max_depth(mut self, max_depth: usize) -> Self {
        self.max_depth = max_depth;
        self
    }

    /// Replace [`Self::max_elements`].
    #[must_use]
    pub const fn with_max_elements(mut self, max_elements: usize) -> Self {
        self.max_elements = max_elements;
        self
    }

    /// Replace [`Self::max_attribute_bytes`].
    #[must_use]
    pub const fn with_max_attribute_bytes(mut self, max_attribute_bytes: usize) -> Self {
        self.max_attribute_bytes = max_attribute_bytes;
        self
    }

    /// Replace [`Self::max_attributes`].
    #[must_use]
    pub const fn with_max_attributes(mut self, max_attributes: usize) -> Self {
        self.max_attributes = max_attributes;
        self
    }

    /// Replace [`Self::max_namespace_ratio`].
    #[must_use]
    pub const fn with_max_namespace_ratio(mut self, max_namespace_ratio: usize) -> Self {
        self.max_namespace_ratio = max_namespace_ratio;
        self
    }

    /// Replace [`Self::namespace_floor_bytes`].
    #[must_use]
    pub const fn with_namespace_floor_bytes(mut self, namespace_floor_bytes: usize) -> Self {
        self.namespace_floor_bytes = namespace_floor_bytes;
        self
    }
}

/// Which bound of [`XmlLimits`] was exceeded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum XmlLimit {
    /// Document size in bytes.
    InputBytes,
    /// Element nesting depth.
    Depth,
    /// Total element count.
    Elements,
    /// Length of one attribute value.
    AttributeBytes,
    /// Attributes on one element.
    Attributes,
    /// Bytes of namespace declarations copied into the result.
    NamespaceBytes,
}

impl XmlLimit {
    /// Stable snake_case label.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::InputBytes => "input_bytes",
            Self::Depth => "depth",
            Self::Elements => "elements",
            Self::AttributeBytes => "attribute_bytes",
            Self::Attributes => "attributes",
            Self::NamespaceBytes => "namespace_bytes",
        }
    }
}

broadcast_core::impl_spec_display!(XmlLimit);

fn exceeded(limit: XmlLimit, max: usize, value: usize) -> LimitExceeded {
    LimitExceeded::new(limit.name(), max as u64, value as u64)
}

/// Running tally of one document against its [`XmlLimits`].
#[derive(Debug, Clone)]
pub struct XmlBudget {
    limits: XmlLimits,
    elements: usize,
    depth: usize,
    document_bytes: usize,
    namespace_bytes: usize,
}

impl XmlBudget {
    /// A fresh tally for one document of unknown length: the namespace bound
    /// is taken against [`XmlLimits::max_bytes`]. Use
    /// [`for_document`](Self::for_document) when the length is known.
    #[must_use]
    pub fn new(limits: XmlLimits) -> Self {
        Self {
            limits,
            elements: 0,
            depth: 0,
            document_bytes: limits.max_bytes,
            namespace_bytes: 0,
        }
    }

    /// A fresh tally for a document of `len` bytes.
    ///
    /// # Errors
    /// [`LimitExceeded`] when `len` is over [`XmlLimits::max_bytes`].
    pub fn for_document(limits: XmlLimits, len: usize) -> Result<Self, LimitExceeded> {
        let budget = Self {
            document_bytes: len,
            ..Self::new(limits)
        };
        budget.check_input(len)?;
        Ok(budget)
    }

    /// The bounds this tally enforces.
    #[must_use]
    pub fn limits(&self) -> &XmlLimits {
        &self.limits
    }

    /// Reject a document longer than [`XmlLimits::max_bytes`].
    pub fn check_input(&self, len: usize) -> Result<(), LimitExceeded> {
        if len > self.limits.max_bytes {
            return Err(exceeded(XmlLimit::InputBytes, self.limits.max_bytes, len));
        }
        Ok(())
    }

    /// Count a start tag (its end, for an empty element, is
    /// [`close_element`](Self::close_element)); fails past the element-count
    /// or depth ceiling.
    pub fn open_element(&mut self) -> Result<(), LimitExceeded> {
        self.elements += 1;
        if self.elements > self.limits.max_elements {
            return Err(exceeded(
                XmlLimit::Elements,
                self.limits.max_elements,
                self.elements,
            ));
        }
        self.depth += 1;
        if self.depth > self.limits.max_depth {
            return Err(exceeded(XmlLimit::Depth, self.limits.max_depth, self.depth));
        }
        Ok(())
    }

    /// Count an end tag.
    pub fn close_element(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    /// Count `bytes` of a namespace declaration about to be copied into the
    /// result; fails past [`XmlLimits::max_namespace_ratio`] times the
    /// document's length and past [`XmlLimits::namespace_floor_bytes`].
    ///
    /// # Errors
    /// [`LimitExceeded`] naming [`XmlLimit::NamespaceBytes`].
    pub fn admit_namespace(&mut self, bytes: usize) -> Result<(), LimitExceeded> {
        self.namespace_bytes = self.namespace_bytes.saturating_add(bytes);
        let max = self
            .document_bytes
            .saturating_mul(self.limits.max_namespace_ratio)
            .max(self.limits.namespace_floor_bytes);
        if self.namespace_bytes > max {
            return Err(exceeded(
                XmlLimit::NamespaceBytes,
                max,
                self.namespace_bytes,
            ));
        }
        Ok(())
    }

    /// Check the `count`-th (1-based) attribute of a start tag, whose
    /// normalized value is `value`.
    pub fn admit_attribute(&self, count: usize, value: &str) -> Result<(), LimitExceeded> {
        if count > self.limits.max_attributes {
            return Err(exceeded(
                XmlLimit::Attributes,
                self.limits.max_attributes,
                count,
            ));
        }
        if value.len() > self.limits.max_attribute_bytes {
            return Err(exceeded(
                XmlLimit::AttributeBytes,
                self.limits.max_attribute_bytes,
                value.len(),
            ));
        }
        Ok(())
    }
}

/// The in-memory writer the manifest and document writers build into.
pub type XmlWriter = Writer<Vec<u8>>;

/// A two-space-indenting [`XmlWriter`]. Every attribute value and text node
/// written through the helpers below is escaped by quick-xml.
#[must_use]
pub fn new_writer() -> XmlWriter {
    Writer::new_with_indent(Vec::new(), ' ', INDENT_SPACES)
}

/// A write into an [`XmlWriter`]'s outcome.
pub type WriteOutcome = core::result::Result<(), WriteRefusal>;

/// Why a [`XmlWriter`] helper refused to write: its own message for a write
/// the writer rejects, or a tag attribute value that is not valid UTF-8.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum WriteRefusal {
    /// The writer refused the event; the string is the writer's message.
    Write(String),
    /// [`open_element`] or [`empty_element`] was given an attribute value
    /// that is not valid UTF-8.
    ValueNotUtf8,
    /// An attribute value or a text node holds a character outside the XML 1.0
    /// §2.2 `Char` production, which `quick-xml` escapes neither (it escapes
    /// only `<`, `>`, `&`, `'` and `"`) and no reader accepts.
    InvalidChar,
}

impl WriteRefusal {
    /// The failure's label — the guard's `name()`/`Display` pair for a
    /// crate error enum.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            WriteRefusal::Write(_) => "write",
            WriteRefusal::ValueNotUtf8 => "value not UTF-8",
            WriteRefusal::InvalidChar => BAD_CHAR,
        }
    }
}

broadcast_core::impl_spec_display!(WriteRefusal);

impl core::error::Error for WriteRefusal {}

fn write_event(w: &mut XmlWriter, event: Event<'_>) -> WriteOutcome {
    w.write_event(event)
        .map_err(|e| WriteRefusal::Write(crate::xml_error::describe_write(&e)))
}

/// `<?xml version="1.0" encoding="{encoding}"?>`.
pub fn write_declaration(w: &mut XmlWriter, encoding: &str) -> WriteOutcome {
    write_event(w, Event::Decl(BytesDecl::new("1.0", Some(encoding), None)))
}

/// The attribute list of an element with none.
pub const NO_ATTRS: &[(&str, &str)] = &[];

/// A start tag for `name` carrying `attrs` in order (values escaped when
/// written).
#[must_use]
pub fn start_tag<'a, V: AsRef<str>>(name: &'a str, attrs: &'a [(&str, V)]) -> BytesStart<'a> {
    let mut start = BytesStart::new(name);
    for (key, value) in attrs {
        start.push_attribute((*key, value.as_ref()));
    }
    start
}

/// `<name a="b">`.
///
/// # Errors
/// [`WriteRefusal::ValueNotUtf8`] if an attribute value is not UTF-8, or
/// [`WriteRefusal::Write`] if the writer refuses the event.
pub fn open_element<V: AsRef<str>>(
    w: &mut XmlWriter,
    name: &str,
    attrs: &[(&str, V)],
) -> WriteOutcome {
    let start = start_tag(name, attrs);
    check_values(&start)?;
    write_event(w, Event::Start(start))
}

/// `<name a="b"/>`.
///
/// # Errors
/// As [`open_element`].
pub fn empty_element<V: AsRef<str>>(
    w: &mut XmlWriter,
    name: &str,
    attrs: &[(&str, V)],
) -> WriteOutcome {
    let start = start_tag(name, attrs);
    check_values(&start)?;
    write_event(w, Event::Empty(start))
}

/// Every attribute value of `start` is valid UTF-8 and inside the XML 1.0
/// §2.2 `Char` production.
fn check_values(start: &BytesStart<'_>) -> WriteOutcome {
    for attribute in start.attributes() {
        let attribute = attribute.map_err(|e| WriteRefusal::Write(e.to_string()))?;
        let value = attribute
            .normalized_value(XmlVersion::Implicit1_0)
            .map_err(|_| WriteRefusal::ValueNotUtf8)?;
        if !value.chars().all(is_xml_char) {
            return Err(WriteRefusal::InvalidChar);
        }
    }
    Ok(())
}

/// `</name>`.
///
/// # Errors
/// [`WriteRefusal::Write`] if the writer refuses the event.
pub fn close_element(w: &mut XmlWriter, name: &str) -> WriteOutcome {
    write_event(w, Event::End(BytesEnd::new(name)))
}

/// Escaped character data.
///
/// # Errors
/// [`WriteRefusal::InvalidChar`] if `text` holds a character outside the XML 1.0
/// §2.2 `Char` production, or [`WriteRefusal::Write`] if the writer refuses the
/// event.
pub fn write_text(w: &mut XmlWriter, text: &str) -> WriteOutcome {
    if !text.chars().all(is_xml_char) {
        return Err(WriteRefusal::InvalidChar);
    }
    write_event(w, Event::Text(BytesText::new(text)))
}

/// A leaf element with escaped text content on one line (`<name>text</name>`).
///
/// # Errors
/// As [`open_element`].
pub fn text_element(w: &mut XmlWriter, name: &str, text: &str) -> WriteOutcome {
    open_element(w, name, NO_ATTRS)?;
    write_text(w, text)?;
    close_element(w, name)
}

/// The written document plus a trailing newline.
#[must_use]
pub fn finish_document(w: XmlWriter) -> String {
    let mut out = String::from_utf8_lossy(&w.into_inner()).into_owned();
    out.push('\n');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn first_char_data(xml: &str) -> Result<Option<String>, XmlCharError> {
        let mut reader = NsReader::from_str(xml);
        loop {
            let event = reader.read_event().map_err(|e| XmlCharError::Reader {
                message: e.to_string(),
            })?;
            if matches!(event, Event::Eof) {
                return Ok(None);
            }
            if let Some(text) = char_data(&event)? {
                return Ok(Some(text));
            }
        }
    }

    #[test]
    fn char_production_boundaries() {
        assert!(is_xml_char('\t') && is_xml_char('\u{10FFFF}'));
        assert!(!is_xml_char('\u{0}') && !is_xml_char('\u{FFFE}') && !is_xml_char('\u{B}'));
    }

    #[test]
    fn resolves_predefined_and_numeric_references() {
        assert_eq!(
            first_char_data("<a>&amp;</a>").unwrap().as_deref(),
            Some("&")
        );
        assert_eq!(
            first_char_data("<a>&#x41;</a>").unwrap().as_deref(),
            Some("A")
        );
    }

    #[test]
    fn rejects_undefined_entity_and_forbidden_character_reference() {
        assert_eq!(
            first_char_data("<a>&nope;</a>").unwrap_err(),
            XmlCharError::UndefinedEntity {
                name: String::from("nope")
            }
        );
        assert_eq!(
            first_char_data("<a>&#1;</a>").unwrap_err(),
            XmlCharError::BadChar
        );
        // The description is unchanged, so a log line still reads the same.
        assert_eq!(
            XmlCharError::UndefinedEntity {
                name: String::from("nope")
            }
            .to_string(),
            "undefined entity reference &nope;"
        );
        assert_eq!(XmlCharError::BadChar.to_string(), BAD_CHAR);
    }

    #[test]
    fn cdata_and_text_pass_through() {
        assert_eq!(
            first_char_data("<a><![CDATA[x<y]]></a>")
                .unwrap()
                .as_deref(),
            Some("x<y")
        );
    }

    #[test]
    fn namespace_uri_is_the_normalized_declaration_value() {
        let mut reader = NsReader::from_str("<p:a xmlns:p=\"urn:x&amp;y&#65;&lt;\tz\"/>");
        let (ns, _) = reader.read_resolved_event().unwrap();
        assert_eq!(namespace_of(ns).unwrap().as_deref(), Some("urn:x&yA< z"));
        let mut reader = NsReader::from_str("<p:a xmlns:p=\"urn:\u{1}\"/>");
        let (ns, _) = reader.read_resolved_event().unwrap();
        assert_eq!(namespace_of(ns).unwrap_err(), XmlCharError::BadChar);
    }

    #[test]
    fn namespace_declarations_may_not_repeat_or_bind_the_reserved_uris() {
        for xml in [
            r#"<a xmlns:p="urn:1" xmlns:p="urn:2"/>"#,
            r#"<a xmlns="urn:1" xmlns="urn:2"/>"#,
            r#"<a xmlns:="urn:1"/>"#,
            r#"<a xmlns="http://www.w3.org/XML/1998/namespace"/>"#,
            r#"<a xmlns="http://www.w3.org/2000/xmlns/"/>"#,
        ] {
            let mut reader = NsReader::from_str(xml);
            let err = reader.read_event().expect_err(xml);
            assert!(
                matches!(err, quick_xml::Error::Namespace(_)),
                "{xml}: {err:?}"
            );
        }
        let mut reader = NsReader::from_str(r#"<a xmlns:p="urn:1"><b xmlns:p="urn:2"/></a>"#);
        assert!(matches!(reader.read_event(), Ok(Event::Start(_))));
        assert!(matches!(reader.read_event(), Ok(Event::Empty(_))));
    }

    #[test]
    fn an_attribute_without_a_name_is_refused_and_the_others_survive() {
        let xml = r#"<a xmlns:p="urn:p" = "1" p:v="2"/>"#;
        let mut reader = NsReader::from_str(xml);
        let (_, event) = reader
            .read_resolved_event()
            .expect("the start tag is readable");
        let Event::Empty(start) = event else {
            panic!("the first event is an empty element");
        };
        let err = read_attributes(&reader, &start, |m| m.to_string()).expect_err("no name");
        assert!(err.contains("missing attribute name"), "{err}");
        let raw: Vec<_> = start
            .attributes()
            .map(|a| a.map(|a| a.key.as_ref().to_string()))
            .collect();
        assert!(raw.iter().any(|a| a.is_err()), "{raw:?}");
    }

    #[test]
    fn a_duplicated_attribute_is_refused_at_its_second_occurrence() {
        let xml = r#"<a x="1" x="2"/>"#;
        let mut reader = NsReader::from_str(xml);
        let (_, event) = reader.read_resolved_event().expect("tag readable");
        let Event::Empty(start) = event else {
            panic!("empty tag");
        };
        let errors: Vec<_> = start.attributes().filter_map(Result::err).collect();
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(errors[0].to_string().contains("duplicated"), "{errors:?}");
        let mut reader = NsReader::from_str(xml);
        assert!(
            reader.read_event().is_ok(),
            "the reader itself does not duplicate-check"
        );
    }

    #[test]
    fn a_tag_rescan_of_the_attributes_past_a_duplicate_skips_the_whole_value() {
        let xml = r#"<a key="1" key="dup x='y'" another="3"/>"#;
        let mut reader = NsReader::from_str(xml);
        let (_, event) = reader.read_resolved_event().expect("tag readable");
        let Event::Empty(start) = event else {
            panic!("empty tag");
        };
        let mut names = Vec::new();
        let mut errors = 0;
        for attr in start.attributes() {
            match attr {
                Ok(a) => names.push((a.key.as_ref().to_string(), a.value.to_string())),
                Err(e) => {
                    assert!(e.to_string().contains("duplicated"), "{e}");
                    errors += 1;
                }
            }
        }
        assert_eq!(errors, 1, "one duplicate");
        assert_eq!(
            names,
            [
                (String::from("key"), String::from("1")),
                (String::from("another"), String::from("3")),
            ],
            "the duplicate's quoted value with spaces is skipped whole"
        );
    }

    #[test]
    fn unknown_prefix_is_an_error() {
        let mut reader = NsReader::from_str("<p:a/>");
        let (ns, _) = reader.read_resolved_event().unwrap();
        assert_eq!(
            namespace_of(ns).unwrap_err(),
            XmlCharError::UnknownPrefix {
                prefix: String::from("p")
            }
        );
        // A caller can match the failure kind without reading the text.
        assert_eq!(
            XmlCharError::UnknownPrefix {
                prefix: String::from("p")
            }
            .to_string(),
            "unknown namespace prefix 'p'"
        );
    }

    /// Wrapper for the reader-failure variant.
    #[test]
    fn reader_failure_keeps_its_description() {
        let err = first_char_data("<a>&#xZZ;</a>").unwrap_err();
        assert!(matches!(err, XmlCharError::Reader { .. }), "{err:?}");
    }

    #[test]
    fn read_attributes_resolves_each_prefix_and_skips_the_declarations() {
        let xml = r#"<a xmlns:p="urn:p" x="1" p:y="2"></a>"#;
        let mut reader = NsReader::from_str(xml);
        let (_, event) = reader.read_resolved_event().unwrap();
        let Event::Start(start) = event else {
            panic!("the first event is a start tag");
        };
        let attributes = read_attributes(&reader, &start, |message| message.to_string()).unwrap();
        assert_eq!(
            attributes.len(),
            2,
            "the xmlns declaration is not an attribute"
        );
        assert_eq!(attributes[0].namespace, None);
        assert_eq!(attributes[0].name, "x");
        assert_eq!(attributes[0].value, "1");
        assert_eq!(attributes[1].namespace.as_deref(), Some("urn:p"));
        assert_eq!(attributes[1].name, "y");
        assert_eq!(attributes[1].value, "2");
    }

    #[test]
    fn read_attributes_reports_a_value_outside_the_char_production() {
        let xml = "<a x=\"\u{1}\"></a>";
        let mut reader = NsReader::from_str(xml);
        let (_, event) = reader.read_resolved_event().unwrap();
        let Event::Start(start) = event else {
            panic!("the first event is a start tag");
        };
        assert_eq!(
            read_attributes(&reader, &start, |_| String::from("refused")).unwrap_err(),
            "refused"
        );
    }

    fn start_attributes(
        xml: &str,
        admit: impl FnMut(usize, &str) -> Result<(), String>,
    ) -> Result<Vec<TagAttribute>, String> {
        let mut reader = NsReader::from_str(xml);
        loop {
            let (_, event) = read_event(&mut reader).map_err(|e| e.to_string())?;
            if let Event::Start(e) | Event::Empty(e) = event {
                return read_attributes_checked(&reader, &e, |m| message_at(&reader, m), admit);
            }
        }
    }

    #[test]
    fn attributes_skip_declarations_and_resolve_namespaces() {
        let attrs = start_attributes(
            r#"<a xmlns="urn:d" xmlns:p="urn:p" plain="1" p:q="2"/>"#,
            |_, _| Ok(()),
        )
        .unwrap();
        assert_eq!(attrs.len(), 2);
        assert_eq!(
            (
                attrs[0].namespace.as_deref(),
                attrs[0].name.as_str(),
                attrs[0].value.as_str()
            ),
            (None, "plain", "1")
        );
        assert_eq!(
            (
                attrs[1].namespace.as_deref(),
                attrs[1].name.as_str(),
                attrs[1].value.as_str()
            ),
            (Some("urn:p"), "q", "2")
        );
    }

    #[test]
    fn attribute_values_are_normalized_and_char_checked() {
        let attrs = start_attributes("<a v=\"x&#10;y&amp;z\"/>", |_, _| Ok(())).unwrap();
        assert_eq!(attrs[0].value, "x\ny&z");
        let literal = start_attributes("<a v=\"a\nb\"/>", |_, _| Ok(())).unwrap();
        assert_eq!(literal[0].value, "a b");
        let err = start_attributes("<a v=\"&#1;\"/>", |_, _| Ok(())).unwrap_err();
        assert!(
            err.starts_with(BAD_CHAR) && err.contains("at byte"),
            "{err}"
        );
    }

    #[test]
    fn admit_sees_the_one_based_count_and_can_veto() {
        let mut seen = Vec::new();
        start_attributes("<a xmlns:p=\"urn:p\" x=\"1\" y=\"22\"/>", |n, v| {
            seen.push((n, v.to_string()));
            Ok(())
        })
        .unwrap();
        assert_eq!(seen, [(1, "1".to_string()), (2, "22".to_string())]);
        let err = start_attributes("<a x=\"1\" y=\"22\"/>", |n, _| {
            if n > 1 {
                Err("too many".to_string())
            } else {
                Ok(())
            }
        })
        .unwrap_err();
        assert_eq!(err, "too many");
    }

    #[test]
    fn unknown_attribute_prefix_is_an_error() {
        let err = start_attributes("<a q:x=\"1\"/>", |_, _| Ok(())).unwrap_err();
        assert!(err.contains("unknown namespace prefix"), "{err}");
    }

    #[test]
    fn budget_trips_each_bound() {
        let limits = XmlLimits {
            max_bytes: 4,
            max_depth: 2,
            max_elements: 4,
            max_attribute_bytes: 2,
            max_attributes: 1,
            max_namespace_ratio: 64,
            namespace_floor_bytes: 0,
        };
        let mut b = XmlBudget::new(limits);
        assert_eq!(
            b.check_input(5).unwrap_err().what,
            XmlLimit::InputBytes.name()
        );
        b.check_input(4).unwrap();
        b.open_element().unwrap();
        b.open_element().unwrap();
        assert_eq!(b.open_element().unwrap_err().what, XmlLimit::Depth.name());
        b.close_element();
        b.close_element();
        b.close_element();
        b.open_element().unwrap();
        assert_eq!(
            b.open_element().unwrap_err().what,
            XmlLimit::Elements.name()
        );
        assert_eq!(
            b.admit_attribute(2, "").unwrap_err(),
            LimitExceeded::new(XmlLimit::Attributes.name(), 1, 2)
        );
        assert_eq!(
            b.admit_attribute(1, "abc").unwrap_err().what,
            XmlLimit::AttributeBytes.name()
        );
        b.admit_attribute(1, "ab").unwrap();
    }

    #[test]
    fn writer_helpers_escape_and_indent() {
        let mut w = new_writer();
        write_declaration(&mut w, "utf-8").unwrap();
        open_element(&mut w, "R", &[("k", "a&b\"c".to_string())]).unwrap();
        empty_element(&mut w, "E", &[("v", "<")]).unwrap();
        text_element(&mut w, "T", "x<y").unwrap();
        close_element(&mut w, "R").unwrap();
        assert_eq!(
            finish_document(w),
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<R k=\"a&amp;b&quot;c\">\n  <E v=\"&lt;\"/>\n  <T>x&lt;y</T>\n</R>\n"
        );
    }

    #[test]
    fn writer_helpers_refuse_a_character_outside_the_char_production() {
        for illegal in [
            "\u{0}", "\u{1}", "\u{8}", "\u{B}", "\u{C}", "\u{1F}", "\u{FFFE}",
        ] {
            let mut w = new_writer();
            assert_eq!(
                open_element(&mut w, "R", &[("k", format!("a{illegal}b"))]),
                Err(WriteRefusal::InvalidChar),
                "attribute value {illegal:?}"
            );
            assert!(w.get_ref().is_empty(), "a refused start tag writes nothing");
            assert_eq!(
                empty_element(&mut w, "E", &[("k", format!("a{illegal}b"))]),
                Err(WriteRefusal::InvalidChar),
                "empty element attribute value {illegal:?}"
            );
            let mut text = new_writer();
            assert_eq!(
                write_text(&mut text, &format!("a{illegal}b")),
                Err(WriteRefusal::InvalidChar),
                "text {illegal:?}"
            );
            assert!(
                text.get_ref().is_empty(),
                "a refused text node writes nothing"
            );
        }
    }

    #[test]
    fn writer_helpers_accept_the_char_production_edges() {
        let mut w = new_writer();
        open_element(&mut w, "R", &[("k", "a\tb\nc\rd\u{FFFD}")]).unwrap();
        text_element(&mut w, "T", "\u{10FFFF}").unwrap();
        close_element(&mut w, "R").unwrap();
        let doc = finish_document(w);
        assert!(
            doc.contains("\u{FFFD}") && doc.contains("\u{10FFFF}"),
            "{doc}"
        );
    }

    #[test]
    fn the_refusal_names_the_char_production() {
        assert_eq!(WriteRefusal::InvalidChar.name(), BAD_CHAR);
        assert_eq!(WriteRefusal::InvalidChar.to_string(), BAD_CHAR);
    }

    #[test]
    fn xml_presets_pin_the_server_and_headend_values() {
        let server = XmlLimits::for_profile(broadcast_core::Profile::Server);
        assert_eq!(server.max_bytes, 128 << 20);
        assert_eq!(server.max_depth, 64);
        assert_eq!(server.max_elements, 1 << 20);
        let headend = XmlLimits::for_profile(broadcast_core::Profile::Headend);
        assert_eq!(headend.max_bytes, 128 << 20);
        assert_eq!(headend.max_depth, 128);
    }

    #[test]
    fn xml_caps_grow_with_the_profile() {
        use broadcast_core::Profile;
        let values = Profile::ALL.map(|p| {
            let l = XmlLimits::for_profile(p);
            [
                l.max_bytes,
                l.max_depth,
                l.max_elements,
                l.max_attribute_bytes,
                l.max_attributes,
            ]
        });
        assert!(
            values
                .windows(2)
                .all(|w| w[0].iter().zip(w[1].iter()).all(|(a, b)| a <= b))
        );
    }

    #[test]
    fn an_unqualified_element_and_a_reserved_prefix_still_resolve() {
        let mut reader = NsReader::from_str(r#"<a xml:lang="en"><b xmlns="urn:1"/></a>"#);
        let (ns, event) = reader.read_resolved_event().unwrap();
        assert!(matches!(ns, ResolveResult::Unbound), "{ns:?}");
        assert!(matches!(event, Event::Start(_)));
        let (_, event) = reader.read_resolved_event().unwrap();
        let Event::Empty(start) = event else {
            panic!("second event is empty");
        };
        let resolver = reader.resolver();
        assert!(matches!(
            resolver.resolve_element(start.name()).0,
            ResolveResult::Bound(uri) if uri.into_inner() == "urn:1"
        ));
    }

    #[test]
    fn a_character_reference_to_the_replacement_characters_is_an_illegal_reference() {
        for xml in ["<a>&#xFFFE;</a>", "<a>&#xFFFF;</a>", "<a>&#0;</a>"] {
            let mut reader = NsReader::from_str(xml);
            let mut err = None;
            loop {
                match reader.read_event() {
                    Ok(Event::Eof) => break,
                    Ok(event) => {
                        if let Err(e) = char_data(&event) {
                            err = Some(e);
                            break;
                        }
                    }
                    Err(e) => {
                        err = Some(XmlCharError::Reader {
                            message: e.to_string(),
                        });
                        break;
                    }
                }
            }
            assert!(err.is_some(), "{xml} must be refused");
        }
    }

    #[test]
    fn attribute_values_keep_their_normalization_choices() {
        let attrs = start_attributes("<a v=\"x\r\ny\tz\u{2028}w\"/>", |_, _| Ok(())).unwrap();
        assert_eq!(attrs[0].value, "x y z\u{2028}w");
        let attrs = start_attributes("<a v=\"  a   b  \"/>", |_, _| Ok(())).unwrap();
        assert_eq!(attrs[0].value, "  a   b  ");
    }

    #[test]
    fn a_cdata_end_marker_in_text_is_escaped_by_the_writer() {
        let mut w = new_writer();
        text_element(&mut w, "T", "a]]>b").unwrap();
        assert_eq!(finish_document(w), "<T>a]]&gt;b</T>\n");
    }
}
