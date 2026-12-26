use super::super::*;
use super::elements::serialize_opt_attr;
use super::helpers::*;

use alloc::borrow::Cow;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::ToString;
use broadcast_common::xml_chars::WriteOutcome;
use quick_xml::Writer;
use quick_xml::events::{BytesEnd, BytesStart, BytesText, Event};
use quick_xml::name::QName;

// ─── XML Serialization Functions ──────────────────────────────────

/// The document's `xmlns:` declarations, all written on `<tt>`: one prefix,
/// one URI, for the whole document, and a prefix for every URI a prefixed name
/// needs. Names are then written by URI, so none can move to another
/// namespace, whatever its original scope was (#1110/TT-W1, #5233).
///
/// The five core bindings (`xmlns=`, `xmlns:tt`, `xmlns:ttp`, `xmlns:tts`,
/// `xmlns:ttm`) come first and belong to the crate, as does the conventional
/// prefix of an extension namespace a modeled name uses (tts: audio, IMSC,
/// EBU-TT, SMPTE-TT, XLink). A prefix the document bound to several URIs goes
/// to the one it was rebound to last; the others are written under a generated
/// `ttmfallbackN` prefix.
pub(crate) struct NamespaceMap<'a> {
    /// The declarations after the five core ones, in the order they are written.
    extra: Vec<(Cow<'a, str>, &'a str)>,
    uri_of: BTreeMap<Cow<'a, str>, &'a str>,
    prefix_of: BTreeMap<&'a str, Cow<'a, str>>,
    /// The default namespace currently in scope during serialization (`""` =
    /// none): the TT namespace from `<tt>`, temporarily replaced while writing
    /// an unprefixed unmodeled element that carries its own `xmlns`.
    pub(crate) default_ns: String,
}

/// The five core bindings always declared on `<tt>` (TTML2 §5.3).
pub(crate) const KEY_BINDINGS: &[(&str, &str)] = &[
    ("", NS_TT),
    ("tt", NS_TT),
    ("ttp", NS_TTP),
    ("tts", NS_TTS),
    ("ttm", NS_TTM),
];

/// Namespaces the crate models with a conventional prefix, declared on
/// `<tt>` on demand whenever the document uses them (TTML2 §5.3,
/// IMSC 1.1 §4, EBU-TT-D, SMPTE-TT, XLink §9.1.5).
pub(crate) const KNOWN_FOREIGN_NAMESPACES: &[(&str, &str)] = &[
    ("tta", NS_TTA),
    ("itts", NS_ITTS),
    ("ittp", NS_ITTP),
    ("ittm", NS_ITTM),
    ("ebuttm", NS_EBUTTM),
    ("ebutts", NS_EBUTTS),
    ("smpte", NS_SMPTE),
    ("xlink", NS_XLINK),
];

fn conventional_prefix(uri: &str) -> Option<&'static str> {
    KNOWN_FOREIGN_NAMESPACES
        .iter()
        .find(|(_, known)| *known == uri)
        .map(|(prefix, _)| *prefix)
}

/// Whether `name` can stand in a tag as one half of a qualified name: the
/// reader would end it, or the tag, at any of the excluded characters.
fn is_name_part(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with(['!', '?'])
        && !name.contains(|c: char| {
            c.is_ascii_whitespace() || matches!(c, ':' | '/' | '<' | '>' | '=' | '"' | '\'')
        })
}

/// What the document asks of its declarations, gathered by
/// [`collect_namespaces`].
pub(super) struct NamespacePlan<'a> {
    bindings: Vec<(Cow<'a, str>, &'a str)>,
    index: BTreeMap<Cow<'a, str>, usize>,
    /// Prefixes rebound to a URI other than their first, with the last such
    /// URI and when it was seen.
    rebound: BTreeMap<&'a str, (&'a str, usize)>,
    rebindings: usize,
    /// Extension namespaces whose names are written with their conventional
    /// prefix.
    modeled: BTreeSet<&'static str>,
    /// URIs a prefixed name is in, in document order.
    used: Vec<&'a str>,
    seen: BTreeSet<&'a str>,
    /// How many prefixes a URI has.
    prefixes: BTreeMap<&'a str, usize>,
    fallbacks: usize,
}

impl<'a> NamespacePlan<'a> {
    fn new() -> Self {
        let mut plan = NamespacePlan {
            bindings: Vec::new(),
            index: BTreeMap::new(),
            rebound: BTreeMap::new(),
            rebindings: 0,
            modeled: BTreeSet::new(),
            used: Vec::new(),
            seen: BTreeSet::new(),
            prefixes: BTreeMap::new(),
            fallbacks: 0,
        };
        for (prefix, uri) in KEY_BINDINGS {
            plan.bind(Cow::Borrowed(prefix), uri);
        }
        plan
    }

    fn bind(&mut self, prefix: Cow<'a, str>, uri: &'a str) {
        self.index.insert(prefix.clone(), self.bindings.len());
        self.bindings.push((prefix, uri));
        *self.prefixes.entry(uri).or_default() += 1;
    }

    /// The document binds `prefix` to `uri` somewhere. A `declared` binding may
    /// take the prefix from an earlier one.
    fn claim(&mut self, prefix: &'a str, uri: &'a str, declared: bool) {
        if !is_name_part(prefix)
            || matches!(prefix, "xml" | "xmlns")
            || matches!(uri, "" | NS_XML | NS_XMLNS)
        {
            return;
        }
        let Some(&at) = self.index.get(prefix) else {
            self.bind(Cow::Borrowed(prefix), uri);
            return;
        };
        if declared
            && self.bindings[at].1 != uri
            && self
                .rebound
                .get(prefix)
                .is_none_or(|(last, _)| *last != uri)
        {
            self.rebindings += 1;
            self.rebound.insert(prefix, (uri, self.rebindings));
        }
    }

    /// A modeled name in the extension namespace `uri` is written.
    pub(super) fn model(&mut self, uri: &'static str) {
        if let Some(prefix) = conventional_prefix(uri) {
            self.modeled.insert(prefix);
            self.claim(prefix, uri, false);
        }
    }

    /// A preserved name in `uri` is written with a prefix, `prefix` if it can be.
    pub(super) fn name(&mut self, prefix: Option<&'a str>, uri: Option<&'a str>) {
        let Some(uri) = uri.filter(|uri| !matches!(*uri, "" | NS_XML | NS_XMLNS)) else {
            return;
        };
        if self.seen.insert(uri) {
            self.used.push(uri);
        }
        if let Some(prefix) = prefix {
            self.claim(prefix, uri, false);
        }
    }

    /// `declarations` are in scope on some element.
    pub(super) fn scope(&mut self, declarations: &'a [(String, String)]) {
        for (prefix, uri) in declarations {
            self.claim(prefix, uri, true);
        }
    }

    /// Declare `uri` under its conventional prefix if that is free, else under
    /// a generated one, unless it has a prefix already.
    fn cover(&mut self, uri: &'a str) {
        if self.prefixes.get(uri).is_some_and(|n| *n > 0) {
            return;
        }
        if let Some(prefix) = conventional_prefix(uri)
            && !self.index.contains_key(prefix)
        {
            self.bind(Cow::Borrowed(prefix), uri);
            return;
        }
        loop {
            let prefix = format!("{FALLBACK_PREFIX}{}", self.fallbacks);
            self.fallbacks += 1;
            if !self.index.contains_key(prefix.as_str()) {
                self.bind(Cow::Owned(prefix), uri);
                return;
            }
        }
    }

    /// Give `prefix` to `uri`; the URI that had it keeps a prefix.
    fn take_over(&mut self, prefix: &str, uri: &'a str) {
        let Some(&at) = self.index.get(prefix) else {
            return;
        };
        let previous = core::mem::replace(&mut self.bindings[at].1, uri);
        *self.prefixes.entry(uri).or_default() += 1;
        if let Some(count) = self.prefixes.get_mut(previous) {
            *count -= 1;
        }
        self.cover(previous);
    }

    fn finish(mut self) -> NamespaceMap<'a> {
        let mut rebound: Vec<_> = core::mem::take(&mut self.rebound).into_iter().collect();
        rebound.sort_by_key(|(_, (_, at))| *at);
        for (prefix, (uri, _)) in rebound {
            let reserved = KEY_BINDINGS.iter().any(|(core, _)| *core == prefix)
                || self.modeled.contains(prefix);
            if reserved {
                self.cover(uri);
            } else {
                self.take_over(prefix, uri);
            }
        }
        for (prefix, uri) in KNOWN_FOREIGN_NAMESPACES {
            if self.modeled.contains(prefix) {
                self.take_over(prefix, uri);
            }
        }
        for uri in core::mem::take(&mut self.used) {
            self.cover(uri);
        }
        let mut prefix_of = BTreeMap::new();
        for (prefix, uri) in &self.bindings {
            if !prefix.is_empty() {
                prefix_of.entry(*uri).or_insert_with(|| prefix.clone());
            }
        }
        NamespaceMap {
            uri_of: self.bindings.iter().cloned().collect(),
            prefix_of,
            extra: self.bindings.split_off(KEY_BINDINGS.len()),
            default_ns: String::from(NS_TT),
        }
    }
}

impl NamespaceMap<'_> {
    /// The declarations to write after the five fixed core bindings.
    pub(crate) fn extra_bindings(&self) -> impl Iterator<Item = (&str, &str)> {
        self.extra.iter().map(|(p, u)| (p.as_ref(), *u))
    }

    /// The qualified name of `local` in the namespace `uri`: under `prefix`
    /// when that is bound to `uri`, else under the prefix that is.
    pub(crate) fn qualified(
        &self,
        prefix: Option<&str>,
        uri: &str,
        local: &str,
    ) -> core::result::Result<String, WriteRefusal> {
        let bound = if uri == NS_XML {
            Some("xml")
        } else {
            prefix
                .filter(|p| !p.is_empty() && self.uri_of.get(*p) == Some(&uri))
                .or_else(|| self.prefix_of.get(uri).map(Cow::as_ref))
        };
        match bound {
            Some(bound) if !local.is_empty() => checked(format!("{bound}:{local}"), local),
            _ => Err(unwritable(local)),
        }
    }

    /// The namespace `name`, an attribute name as written, is in.
    fn namespace_of<'n>(&'n self, name: &'n str) -> (&'n str, &'n str) {
        match name.split_once(':') {
            Some(("xml", local)) => (NS_XML, local),
            Some(("xmlns", local)) => (NS_XMLNS, local),
            Some((prefix, local)) => (self.uri_of.get(prefix).copied().unwrap_or(""), local),
            None => ("", name),
        }
    }
}

pub(crate) fn unwritable(name: &str) -> WriteRefusal {
    WriteRefusal::Write(format!("{name:?} cannot be written as an XML name"))
}

/// `name`, if a reader takes it whole and finds `local` in it.
pub(crate) fn checked(name: String, local: &str) -> core::result::Result<String, WriteRefusal> {
    let read = QName(&name);
    if read.local_name().into_inner() == local && local.split(':').all(is_name_part) {
        Ok(name)
    } else {
        Err(unwritable(local))
    }
}

// ─── quick-xml writer plumbing ──────────────────────────────────────
//
// The document is written through a plain (non-indenting) `quick_xml::Writer`:
// mixed content (`<p>` text interleaved with `<span>`/`<br>`) must not gain
// whitespace, so the layout whitespace between block elements is emitted
// explicitly as text events. Every tag goes out as a `BytesStart`/`BytesEnd`
// event and every attribute value and text node is escaped by quick-xml.
// Writing to the in-memory `Vec` has one failure to report: an attribute
// value that is not valid UTF-8 (the writer refuses that event).

/// The writer every serializer appends to: a `quick_xml::Writer` plus a
/// "compact" depth. While it is non-zero (inside `<p>`/`<span>`, whose content
/// is whitespace-significant mixed content) layout whitespace is suppressed, so
/// serializing metadata/animation/foreign children there inserts no text node
/// (#1110/TT-W1).
pub(crate) struct W {
    pub(crate) inner: Writer<Vec<u8>>,
    pub(crate) compact: usize,
}

impl W {
    pub(crate) fn new() -> Self {
        W {
            inner: Writer::new(Vec::new()),
            compact: 0,
        }
    }

    pub(crate) fn into_inner(self) -> Vec<u8> {
        self.inner.into_inner()
    }
}

pub(crate) fn emit(w: &mut W, event: Event<'_>) -> WriteOutcome {
    w.inner
        .write_event(event)
        .map_err(|e| WriteRefusal::Write(e.to_string()))
}

/// Layout whitespace (spaces/newlines) between block elements; dropped inside
/// mixed content (see [`W`]).
pub(crate) fn layout(w: &mut W, whitespace: &str) -> WriteOutcome {
    if w.compact > 0 {
        return Ok(());
    }
    emit(w, Event::Text(BytesText::from_escaped(whitespace)))
}

/// Two spaces per nesting level.
pub(crate) fn put_indent(w: &mut W, level: usize) -> WriteOutcome {
    layout(w, &"  ".repeat(level))
}

pub(crate) fn put_nl(w: &mut W) -> WriteOutcome {
    layout(w, "\n")
}

/// Character data, escaped by quick-xml.
pub(crate) fn put_text(w: &mut W, content: &str) -> WriteOutcome {
    emit(w, Event::Text(BytesText::new(content)))
}

/// `<tag .../>` followed by a newline.
pub(crate) fn empty_line(w: &mut W, t: BytesStart<'_>) -> WriteOutcome {
    emit(w, Event::Empty(t))?;
    put_nl(w)
}

/// `<tag .../>` with no layout whitespace (inline content).
pub(crate) fn empty_inline(w: &mut W, t: BytesStart<'_>) -> WriteOutcome {
    emit(w, Event::Empty(t))
}

/// `<tag ...>` followed by a newline.
pub(crate) fn start_line(w: &mut W, t: BytesStart<'_>) -> WriteOutcome {
    emit(w, Event::Start(t))?;
    put_nl(w)
}

/// `<tag ...>` with no layout whitespace (inline content or a text-only body).
pub(crate) fn start_inline(w: &mut W, t: BytesStart<'_>) -> WriteOutcome {
    emit(w, Event::Start(t))
}

/// An indented `</tag>` followed by a newline.
pub(crate) fn end_line(w: &mut W, level: usize, name: &str) -> WriteOutcome {
    put_indent(w, level)?;
    end_inline_line(w, name)
}

/// `</tag>` followed by a newline (the text body before it was written inline).
pub(crate) fn end_inline_line(w: &mut W, name: &str) -> WriteOutcome {
    emit(w, Event::End(BytesEnd::new(name)))?;
    put_nl(w)
}

/// `</tag>` with no layout whitespace.
pub(crate) fn end_inline(w: &mut W, name: &str) -> WriteOutcome {
    emit(w, Event::End(BytesEnd::new(name)))
}

/// Add an attribute (value escaped by quick-xml).
pub(crate) fn push_attr(t: &mut BytesStart<'_>, name: &str, value: &str) {
    t.push_attribute((name, value));
}

/// Write preserved foreign attributes at the end of an element's opening
/// tag (TTML2 §7.2, #1110/TT-W1). One that names an attribute the tag already
/// has, or that has no XML name, is refused: no reader would take the element.
pub(crate) fn serialize_ns_attrs(
    t: &mut BytesStart<'_>,
    attrs: &[ForeignAttribute],
    ns: &NamespaceMap<'_>,
) -> WriteOutcome {
    if attrs.is_empty() {
        return Ok(());
    }
    let written: Vec<String> = t
        .attributes()
        .flatten()
        .map(|a| String::from(a.key.into_inner()))
        .collect();
    let mut taken: BTreeSet<(&str, &str)> =
        written.iter().map(|name| ns.namespace_of(name)).collect();
    for attr in attrs {
        let uri = attr.namespace.as_deref().unwrap_or("");
        let local = attr.local_name.as_str();
        let name = if uri.is_empty() {
            checked(String::from(local), local).and_then(|name| {
                if name == "xmlns" {
                    Err(unwritable(local))
                } else {
                    Ok(name)
                }
            })?
        } else {
            ns.qualified(attr.prefix.as_deref(), uri, local)?
        };
        if !taken.insert((uri, local)) {
            return Err(WriteRefusal::Write(format!(
                "an element has two attributes {name:?}"
            )));
        }
        push_attr(t, &name, &attr.value);
    }
    Ok(())
}

/// Write `xml:space` (§7.7): `Some(Default)` comes from an explicit
/// `xml:space="default"`, `None` from its absence, so both spellings
/// round-trip distinctly (#1110/TT-W1).
pub(crate) fn serialize_xml_space(
    t: &mut BytesStart<'_>,
    space: &Option<XmlSpace>,
) -> WriteOutcome {
    if let Some(space) = space {
        push_attr(t, "xml:space", space.name());
    }
    Ok(())
}

/// Write `xml:base` (TTML2 §7.4, #1110/TT-W1).
pub(crate) fn serialize_xml_base(t: &mut BytesStart<'_>, base: &Option<String>) -> WriteOutcome {
    serialize_opt_attr(t, "xml:base", base)
}

/// Walk the whole document once and plan its declarations: every binding the
/// document carried, every namespace a preserved name is in, and every
/// extension namespace a modeled name uses.
/// Iterative: span/metadata chains built via the struct API are unbounded.
pub(crate) fn collect_namespaces(tt: &TtElement) -> NamespaceMap<'_> {
    let mut ns = NamespacePlan::new();

    if [
        &tt.ittp_active_area,
        &tt.ittp_aspect_ratio,
        &tt.ittp_progressively_decodable,
    ]
    .iter()
    .any(|value| value.is_some())
    {
        ns.model(NS_ITTP);
    }

    let mut stack: Vec<WalkNode> = alloc::vec![WalkNode::Tt(tt)];
    while let Some(node) = stack.pop() {
        match node {
            WalkNode::Tt(tt) => {
                ns.scope(tt.scoped_namespaces.as_deref().unwrap_or_default());
                push_attrs(&mut ns, &tt.foreign_attributes);
                for u in &tt.unknown_children {
                    stack.push(WalkNode::Unknown(u));
                }
                if let Some(ref head) = tt.head {
                    stack.push(WalkNode::Head(head));
                }
                if let Some(ref body) = tt.body {
                    stack.push(WalkNode::Body(body));
                }
            }
            WalkNode::Head(head) => {
                push_attrs(&mut ns, &head.foreign_attributes);
                for u in &head.unknown_children {
                    stack.push(WalkNode::Unknown(u));
                }
                if let Some(ref resources) = head.resources {
                    stack.push(WalkNode::Resources(resources));
                }
                if let Some(ref styling) = head.styling {
                    stack.push(WalkNode::Styling(styling));
                }
                if let Some(ref layout) = head.layout {
                    stack.push(WalkNode::Layout(layout));
                }
                for m in &head.metadata {
                    stack.push(WalkNode::Meta(m));
                }
            }
            WalkNode::Body(body) => {
                push_attrs(&mut ns, &body.foreign_attributes);
                style_attrs_namespaces(&body.style_attributes, &mut ns);
                for u in &body.unknown_children {
                    stack.push(WalkNode::Unknown(u));
                }
                for d in &body.divs {
                    stack.push(WalkNode::Div(d));
                }
                for m in &body.metadata {
                    stack.push(WalkNode::Meta(m));
                }
                for a in &body.animations {
                    let AnimationChild::Set(set) = a;
                    stack.push(WalkNode::Set(set));
                }
            }
            WalkNode::Div(div) => {
                push_attrs(&mut ns, &div.foreign_attributes);
                style_attrs_namespaces(&div.style_attributes, &mut ns);
                if div.smpte_background_image.is_some() {
                    ns.model(NS_SMPTE);
                }
                for u in &div.unknown_children {
                    stack.push(WalkNode::Unknown(u));
                }
                for p in &div.paragraphs {
                    stack.push(WalkNode::P(p));
                }
                for img in &div.images {
                    stack.push(WalkNode::Image(img));
                }
                for a in &div.audio {
                    stack.push(WalkNode::Audio(a));
                }
                for m in &div.metadata {
                    stack.push(WalkNode::Meta(m));
                }
                for a in &div.animations {
                    let AnimationChild::Set(set) = a;
                    stack.push(WalkNode::Set(set));
                }
            }
            WalkNode::P(p) => {
                push_attrs(&mut ns, &p.foreign_attributes);
                style_attrs_namespaces(&p.style_attributes, &mut ns);
                push_inlines(&mut ns, &p.content, &mut stack);
                for u in &p.unknown_children {
                    stack.push(WalkNode::Unknown(u));
                }
                for m in &p.metadata {
                    stack.push(WalkNode::Meta(m));
                }
                for a in &p.animations {
                    let AnimationChild::Set(set) = a;
                    stack.push(WalkNode::Set(set));
                }
            }
            WalkNode::Span(span) => {
                push_attrs(&mut ns, &span.foreign_attributes);
                style_attrs_namespaces(&span.style_attributes, &mut ns);
                push_inlines(&mut ns, &span.content, &mut stack);
                for u in &span.unknown_children {
                    stack.push(WalkNode::Unknown(u));
                }
                for m in &span.metadata {
                    stack.push(WalkNode::Meta(m));
                }
                for a in &span.animations {
                    let AnimationChild::Set(set) = a;
                    stack.push(WalkNode::Set(set));
                }
            }
            WalkNode::Image(img) => {
                push_attrs(&mut ns, &img.foreign_attributes);
                style_attrs_namespaces(&img.style_attributes, &mut ns);
                if img.xlink_href.is_some()
                    || img.xlink_role.is_some()
                    || img.xlink_arcrole.is_some()
                    || img.xlink_title.is_some()
                    || img.xlink_show.is_some()
                {
                    ns.model(NS_XLINK);
                }
                for u in &img.unknown_children {
                    stack.push(WalkNode::Unknown(u));
                }
                for s in &img.sources {
                    stack.push(WalkNode::Source(s));
                }
                for m in &img.metadata {
                    stack.push(WalkNode::Meta(m));
                }
                for a in &img.animations {
                    let AnimationChild::Set(set) = a;
                    stack.push(WalkNode::Set(set));
                }
            }
            WalkNode::Audio(audio) => {
                push_attrs(&mut ns, &audio.foreign_attributes);
                style_attrs_namespaces(&audio.style_attributes, &mut ns);
                for u in &audio.unknown_children {
                    stack.push(WalkNode::Unknown(u));
                }
                for s in &audio.sources {
                    stack.push(WalkNode::Source(s));
                }
                for m in &audio.metadata {
                    stack.push(WalkNode::Meta(m));
                }
                for a in &audio.animations {
                    let AnimationChild::Set(set) = a;
                    stack.push(WalkNode::Set(set));
                }
            }
            WalkNode::Meta(meta) => match meta {
                MetadataChild::Metadata(m) => {
                    push_attrs(&mut ns, &m.foreign_attributes);
                    ns.scope(m.scoped_namespaces.as_deref().unwrap_or_default());
                    for c in &m.children {
                        stack.push(WalkNode::Meta(c));
                    }
                    for u in &m.unknown_children {
                        stack.push(WalkNode::Unknown(u));
                    }
                }
                MetadataChild::TtmTitle(t)
                | MetadataChild::TtmDesc(t)
                | MetadataChild::TtmCopyright(t) => {
                    push_attrs(&mut ns, &t.foreign_attributes);
                    ns.scope(t.scoped_namespaces.as_deref().unwrap_or_default());
                    for u in &t.unknown_children {
                        stack.push(WalkNode::Unknown(u));
                    }
                }
                MetadataChild::TtmAgent(a) => {
                    push_attrs(&mut ns, &a.foreign_attributes);
                    ns.scope(a.scoped_namespaces.as_deref().unwrap_or_default());
                    for n in &a.names {
                        stack.push(WalkNode::Name(n));
                    }
                    for u in &a.unknown_children {
                        stack.push(WalkNode::Unknown(u));
                    }
                }
                MetadataChild::TtmName(n) => {
                    stack.push(WalkNode::Name(n));
                }
                MetadataChild::TtmItem(item) => {
                    push_attrs(&mut ns, &item.foreign_attributes);
                    ns.scope(item.scoped_namespaces.as_deref().unwrap_or_default());
                    for i in &item.items {
                        stack.push(WalkNode::Item(i));
                    }
                    for u in &item.unknown_children {
                        stack.push(WalkNode::Unknown(u));
                    }
                }
                MetadataChild::EbuttmDocumentMetadata(eb) => {
                    push_attrs(&mut ns, &eb.foreign_attributes);
                    ns.scope(eb.scoped_namespaces.as_deref().unwrap_or_default());
                    ns.model(NS_EBUTTM);
                    for c in &eb.children {
                        stack.push(WalkNode::Meta(c));
                    }
                    for u in &eb.unknown_children {
                        stack.push(WalkNode::Unknown(u));
                    }
                }
                MetadataChild::EbuttmConformsToStandard(cs) => {
                    push_attrs(&mut ns, &cs.foreign_attributes);
                    ns.scope(cs.scoped_namespaces.as_deref().unwrap_or_default());
                    ns.model(NS_EBUTTM);
                }
                MetadataChild::IttmAltText(alt) => {
                    push_attrs(&mut ns, &alt.foreign_attributes);
                    ns.scope(alt.scoped_namespaces.as_deref().unwrap_or_default());
                    ns.model(NS_ITTM);
                    for u in &alt.unknown_children {
                        stack.push(WalkNode::Unknown(u));
                    }
                }
                MetadataChild::Unknown(u) => {
                    stack.push(WalkNode::Unknown(u));
                }
            },
            WalkNode::Name(n) => {
                push_attrs(&mut ns, &n.foreign_attributes);
                ns.scope(n.scoped_namespaces.as_deref().unwrap_or_default());
                for u in &n.unknown_children {
                    stack.push(WalkNode::Unknown(u));
                }
            }
            WalkNode::Item(item) => {
                push_attrs(&mut ns, &item.foreign_attributes);
                ns.scope(item.scoped_namespaces.as_deref().unwrap_or_default());
                for i in &item.items {
                    stack.push(WalkNode::Item(i));
                }
                for u in &item.unknown_children {
                    stack.push(WalkNode::Unknown(u));
                }
            }
            WalkNode::Set(set) => {
                push_attrs(&mut ns, &set.foreign_attributes);
                style_attrs_namespaces(&set.style_attributes, &mut ns);
                for m in &set.metadata {
                    stack.push(WalkNode::Meta(m));
                }
                for u in &set.unknown_children {
                    stack.push(WalkNode::Unknown(u));
                }
            }
            WalkNode::Styling(styling) => {
                push_attrs(&mut ns, &styling.foreign_attributes);
                for i in &styling.initials {
                    push_attrs(&mut ns, &i.foreign_attributes);
                    style_attrs_namespaces(&i.style_attributes, &mut ns);
                    for u in &i.unknown_children {
                        stack.push(WalkNode::Unknown(u));
                    }
                }
                for s in &styling.styles {
                    push_attrs(&mut ns, &s.foreign_attributes);
                    style_attrs_namespaces(&s.style_attributes, &mut ns);
                    for u in &s.unknown_children {
                        stack.push(WalkNode::Unknown(u));
                    }
                }
                for u in &styling.unknown_children {
                    stack.push(WalkNode::Unknown(u));
                }
            }
            WalkNode::Layout(layout) => {
                push_attrs(&mut ns, &layout.foreign_attributes);
                for r in &layout.regions {
                    push_attrs(&mut ns, &r.foreign_attributes);
                    style_attrs_namespaces(&r.style_attributes, &mut ns);
                    for m in &r.metadata {
                        stack.push(WalkNode::Meta(m));
                    }
                    for a in &r.animations {
                        let AnimationChild::Set(set) = a;
                        stack.push(WalkNode::Set(set));
                    }
                    for st in &r.styles {
                        push_attrs(&mut ns, &st.foreign_attributes);
                        style_attrs_namespaces(&st.style_attributes, &mut ns);
                        for u in &st.unknown_children {
                            stack.push(WalkNode::Unknown(u));
                        }
                    }
                    for u in &r.unknown_children {
                        stack.push(WalkNode::Unknown(u));
                    }
                }
                for u in &layout.unknown_children {
                    stack.push(WalkNode::Unknown(u));
                }
            }
            WalkNode::Resources(resources) => {
                push_attrs(&mut ns, &resources.foreign_attributes);
                for d in &resources.data {
                    stack.push(WalkNode::Data(d));
                }
                for i in &resources.images {
                    stack.push(WalkNode::Image(i));
                }
                for a in &resources.audio {
                    stack.push(WalkNode::Audio(a));
                }
                for f in &resources.fonts {
                    stack.push(WalkNode::Font(f));
                }
                for m in &resources.metadata {
                    stack.push(WalkNode::Meta(m));
                }
                for u in &resources.unknown_children {
                    stack.push(WalkNode::Unknown(u));
                }
            }
            WalkNode::Data(data) => {
                push_attrs(&mut ns, &data.foreign_attributes);
                for c in &data.chunks {
                    push_attrs(&mut ns, &c.foreign_attributes);
                }
                for s in &data.sources {
                    stack.push(WalkNode::Source(s));
                }
                for m in &data.metadata {
                    stack.push(WalkNode::Meta(m));
                }
                for u in &data.unknown_children {
                    stack.push(WalkNode::Unknown(u));
                }
            }
            WalkNode::Font(font) => {
                push_attrs(&mut ns, &font.foreign_attributes);
                for a in &font.animations {
                    let AnimationChild::Set(set) = a;
                    stack.push(WalkNode::Set(set));
                }
                for s in &font.sources {
                    stack.push(WalkNode::Source(s));
                }
                for m in &font.metadata {
                    stack.push(WalkNode::Meta(m));
                }
                for u in &font.unknown_children {
                    stack.push(WalkNode::Unknown(u));
                }
            }
            WalkNode::Source(source) => {
                push_attrs(&mut ns, &source.foreign_attributes);
                if let Some(ref d) = source.data {
                    stack.push(WalkNode::Data(d));
                }
                for m in &source.metadata {
                    stack.push(WalkNode::Meta(m));
                }
                for u in &source.unknown_children {
                    stack.push(WalkNode::Unknown(u));
                }
            }
            WalkNode::Unknown(u) => {
                // The subtree's own scope declarations first: the local
                // scope must win over bindings inherited from ancestors
                // (#1110/TT-W1).
                ns.scope(u.scoped_namespaces.as_deref().unwrap_or_default());
                if let Some(prefix) = u.prefix.as_deref().filter(|p| !p.is_empty()) {
                    ns.name(Some(prefix), u.namespace.as_deref());
                }
                push_attrs(&mut ns, &u.attributes);
                for c in &u.children {
                    if let UnknownNode::Element(e) = c {
                        stack.push(WalkNode::Unknown(e));
                    }
                }
            }
        }
    }

    ns.finish()
}
