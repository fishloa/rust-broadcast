use super::super::*;
use super::elements::*;
use super::helpers::*;

use alloc::format;
use alloc::string::ToString;
use broadcast_common::xml_chars::WriteOutcome;
use quick_xml::Writer;
use quick_xml::events::{BytesEnd, BytesStart, BytesText, Event};

// ─── XML Serialization Functions ──────────────────────────────────

/// A document-wide `xmlns:` prefix map, built once by
/// [`Document::to_xml`] before serialization so every namespace the
/// document carried is declared exactly once on `<tt>` and each preserved
/// prefix keeps its original binding where possible (#1110/TT-W1).
///
/// The five core bindings (`xmlns=`, `xmlns:tt`, `xmlns:ttp`, `xmlns:tts`,
/// `xmlns:ttm`) are always emitted first — matching the pre-#1110 output
/// byte-for-byte. Well-known extension namespaces (tts: audio, IMSC,
/// EBU-TT, SMPTE-TT, XLink) are appended on demand whenever the document
/// uses them; preserved foreign namespaces are appended in document order
/// with their original prefixes. A foreign URI whose original prefix is
/// already taken by a different URI gets a generated `ttmfallbackN`
/// prefix: the URI round-trips unchanged, only the prefix spelling
/// differs (XML forbids one prefix bound to two URIs at the same time).
pub(crate) struct NamespaceMap {
    /// `(prefix, uri)` pairs in declaration order (core bindings first).
    pub(crate) bindings: Vec<(String, String)>,
    /// The default namespace currently in scope during serialization (`""` =
    /// none): the TT namespace from `<tt>`, temporarily replaced while writing
    /// an unprefixed unmodeled element that carries its own `xmlns`.
    pub(crate) default_ns: String,
    /// `xmlns:` declarations that were scoped below `<tt>` (foreign
    /// attributes or unknown elements carrying their own declarations).
    /// Re-emitted on `<tt>` so the document stays namespace-equivalent
    /// even though the original scope was narrower (TTML2 §7.2, #1110).
    pub(crate) scoped: Vec<(String, String)>,
    /// Scope-narrowing `xmlns:` overrides recorded in document order. XML
    /// NS 1.0 resolves a prefix on an element to the *last* matching
    /// declaration in document order, so when one prefix was overridden at
    /// several scopes the final URI per prefix is re-emitted last on `<tt>`,
    /// which makes every foreign attribute, element and text node re-parse
    /// with exactly the namespace it had originally (#1110/TT-W1).
    pub(crate) last_wins: Vec<(String, String)>,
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

impl NamespaceMap {
    /// The map with only the five core bindings; extension bindings are
    /// added on demand during the collection pass or on first use.
    pub(crate) fn new() -> Self {
        NamespaceMap {
            bindings: KEY_BINDINGS
                .iter()
                .map(|(p, u)| (String::from(*p), String::from(*u)))
                .collect(),
            default_ns: String::from(NS_TT),
            scoped: Vec::new(),
            last_wins: Vec::new(),
        }
    }

    /// The declarations to write after the five fixed core bindings.
    pub(crate) fn extra_bindings(&self) -> impl Iterator<Item = (&str, &str)> {
        self.bindings[KEY_BINDINGS.len()..]
            .iter()
            .map(|(p, u)| (p.as_str(), u.as_str()))
    }

    /// Declare a crate-modeled extension namespace under its conventional
    /// prefix (no-op if already declared or the URI is core/unknown).
    pub(crate) fn add_well_known(&mut self, uri: &str) {
        if self.prefix_for(uri).is_some() {
            return;
        }
        if let Some((prefix, _)) = KNOWN_FOREIGN_NAMESPACES.iter().find(|(_, u)| *u == uri) {
            self.add_binding(prefix, uri);
        }
    }

    /// Record a preserved original binding. Core bindings may never be
    /// clobbered; a well-known or already-used prefix claiming a different
    /// URI falls through to [`NamespaceMap::add_fallback`].
    pub(crate) fn add_binding(&mut self, prefix: &str, uri: &str) {
        if prefix.is_empty() || KEY_BINDINGS.iter().any(|(p, _)| *p == prefix) {
            return;
        }
        if let Some((_, bound)) = self.bindings.iter().find(|(p, _)| p == prefix) {
            if bound != uri {
                if self.scoped.iter().any(|(p, u)| p == prefix && u == bound) {
                    // `uri` is the prefix's original binding and `bound` is
                    // an inner-scope override recorded in `scoped`: register
                    // the original under a fallback so the override can take
                    // the prefix verbatim on `<tt>` (#1110/TT-W1).
                    self.add_fallback(uri);
                }
                return;
            }
            return;
        }
        self.bindings
            .push((String::from(prefix), String::from(uri)));
    }

    /// Bind `uri` under its conventional prefix if free, else under a
    /// generated `ttmfallbackN` (never overwrites an existing binding).
    pub(crate) fn add_fallback(&mut self, uri: &str) {
        self.add_fallback_excluding(uri, None)
    }

    /// [`NamespaceMap::add_fallback`], ignoring a binding that is about to be
    /// taken over by another URI (the self-heal pass in
    /// [`collect_namespaces`] replaces a prefix's URI, so the previous owner
    /// must still get a declaration of its own even though it currently owns
    /// `exclude_prefix`).
    pub(crate) fn add_fallback_excluding(&mut self, uri: &str, exclude_prefix: Option<&str>) {
        let covered = self
            .bindings
            .iter()
            .any(|(p, u)| u == uri && exclude_prefix.is_none_or(|excluded| p != excluded));
        if covered {
            return;
        }
        if let Some((prefix, _)) = KNOWN_FOREIGN_NAMESPACES.iter().find(|(_, u)| *u == uri)
            && !self.bindings.iter().any(|(p, _)| p == prefix)
        {
            self.bindings
                .push((String::from(*prefix), String::from(uri)));
            return;
        }
        for n in 0u32.. {
            let prefix = format!("{FALLBACK_PREFIX}{n}");
            if !self.bindings.iter().any(|(p, _)| p == &prefix) {
                self.bindings.push((prefix, String::from(uri)));
                return;
            }
        }
    }

    /// Record an `xmlns:` declaration that scoped below `<tt>`. A
    /// declaration equal to an existing binding is a no-op; a *new* URI for
    /// an already-owned prefix is an inner-scope override, recorded in
    /// `scoped` (re-emitted on `<tt>`, which only widens the scope) and in
    /// document order in `last_wins` for the self-heal pass in
    /// [`collect_namespaces`] (#1110/TT-W1).
    pub(crate) fn add_scoped(&mut self, prefix: &str, uri: &str) {
        if prefix == "xml" || prefix == "xmlns" || uri == NS_XML || uri == NS_XMLNS {
            return;
        }
        // Already a `<tt>` declaration of this exact pair (core binding,
        // collected foreign binding, or earlier capture): nothing to record.
        if self.bindings.iter().any(|(p, u)| p == prefix && u == uri) {
            return;
        }
        if self.scoped.iter().any(|(p, u)| p == prefix && u == uri) {
            return;
        }
        // An earlier recorded override of this prefix was an outer-scope
        // binding superseded by this one in document order; drop it (the
        // surviving record is the last one, see `last_wins`).
        if let Some(prev) = self.scoped.iter().position(|(p, _)| p == prefix) {
            self.scoped.remove(prev);
        }
        if self.bindings.iter().any(|(p, _)| p == prefix) {
            self.scoped.push((String::from(prefix), String::from(uri)));
        } else {
            self.bindings
                .push((String::from(prefix), String::from(uri)));
        }
        if let Some(prev) = self.last_wins.iter().position(|(p, _)| p == prefix) {
            self.last_wins.remove(prev);
        }
        self.last_wins
            .push((String::from(prefix), String::from(uri)));
    }

    /// The prefix currently bound to `uri`, if any.
    pub(crate) fn prefix_for(&self, uri: &str) -> Option<&str> {
        self.bindings
            .iter()
            .find(|(_, u)| u == uri)
            .map(|(p, _)| p.as_str())
    }

    /// The prefix to write for a preserved attribute or element: the
    /// recorded original binding when it matches, else the first binding
    /// for the URI, else a fallback bound on the spot (self-healing for
    /// struct-built trees; `to_xml`'s collection pass declares everything
    /// up front, so normally the first two arms always hit).
    pub(crate) fn prefix_for_attr(&mut self, attr: &ForeignAttribute) -> String {
        let uri = match attr.namespace.as_deref() {
            Some(uri) => uri,
            None => return String::new(),
        };
        // The `xml` prefix is bound to the XML namespace by definition and no
        // other prefix may be (Namespaces in XML 1.0 §3): never declare one.
        if uri == NS_XML {
            return String::from("xml");
        }
        // A scoped override of this prefix (recorded by `add_scoped`) wins
        // for the prefix spelling the attribute originally used, so an
        // inner-scope `xmlns:v` re-binding is reproduced verbatim.
        if let Some(prefix) = attr.prefix.as_deref()
            && self.scoped.iter().any(|(p, u)| p == prefix && u == uri)
        {
            return String::from(prefix);
        }
        if let Some(prefix) = attr.prefix.as_deref()
            && self.bindings.iter().any(|(p, u)| p == prefix && u == uri)
        {
            return String::from(prefix);
        }
        if let Some(prefix) = self.prefix_for(uri) {
            return String::from(prefix);
        }
        self.add_fallback(uri);
        String::from(self.prefix_for(uri).unwrap_or(FALLBACK_PREFIX))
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
/// tag (TTML2 §7.2, #1110/TT-W1). Never skips one: an attribute whose
/// namespace is undeclared (only possible for trees built through the
/// struct API without going through `to_xml`'s collection pass) still
/// gets written under a fallback prefix.
pub(crate) fn serialize_ns_attrs(
    t: &mut BytesStart<'_>,
    attrs: &[ForeignAttribute],
    ns: &mut NamespaceMap,
) -> WriteOutcome {
    for attr in attrs {
        match attr.namespace.as_deref() {
            // Unprefixed attribute in no namespace (struct-built trees only;
            // a parsed document's unprefixed attributes are in the element's
            // default namespace and are modeled fields, never foreign).
            None => push_attr(t, &attr.local_name, &attr.value),
            Some(_uri) => {
                let prefix = ns.prefix_for_attr(attr);
                push_attr(t, &format!("{prefix}:{}", attr.local_name), &attr.value);
            }
        }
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

/// Walk the whole document once in document order and build the namespace
/// map: every preserved original prefix binding is recorded (preserving the
/// spelling used in the source), and every namespace the document merely
/// *uses* (a modeled extension attribute, an IMSC/EBU/SMPTE/XLink value) is
/// declared under its conventional prefix. A preserved prefix that collides
/// with a different URI gets a `ttmfallbackN` binding so nothing is lost.
/// Iterative: span/metadata chains built via the struct API are unbounded.
pub(crate) fn collect_namespaces(tt: &mut TtElement) -> NamespaceMap {
    let mut ns = NamespaceMap::new();

    // Element-level extension attributes modeled by the crate.
    for attrs in [
        &tt.ittp_active_area,
        &tt.ittp_aspect_ratio,
        &tt.ittp_progressively_decodable,
    ] {
        if attrs.is_some() {
            ns.add_well_known(NS_ITTP);
        }
    }
    if tt.tts_extent.is_some() {
        ns.add_well_known(NS_TTS);
    }

    let mut stack: Vec<WalkNode> = alloc::vec![WalkNode::Tt(tt)];
    while let Some(node) = stack.pop() {
        match node {
            WalkNode::Tt(tt) => {
                register_scoped(&mut ns, tt.scoped_namespaces.as_deref().unwrap_or_default());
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
                    ns.add_well_known(NS_SMPTE);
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
                if img.tts_extent.is_some() {
                    ns.add_well_known(NS_TTS);
                }
                if img.xlink_href.is_some()
                    || img.xlink_role.is_some()
                    || img.xlink_arcrole.is_some()
                    || img.xlink_title.is_some()
                    || img.xlink_show.is_some()
                {
                    ns.add_well_known(NS_XLINK);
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
                    register_scoped(&mut ns, m.scoped_namespaces.as_deref().unwrap_or_default());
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
                    register_scoped(&mut ns, t.scoped_namespaces.as_deref().unwrap_or_default());
                    for u in &t.unknown_children {
                        stack.push(WalkNode::Unknown(u));
                    }
                }
                MetadataChild::TtmAgent(a) => {
                    push_attrs(&mut ns, &a.foreign_attributes);
                    register_scoped(&mut ns, a.scoped_namespaces.as_deref().unwrap_or_default());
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
                    register_scoped(
                        &mut ns,
                        item.scoped_namespaces.as_deref().unwrap_or_default(),
                    );
                    for i in &item.items {
                        stack.push(WalkNode::Item(i));
                    }
                    for u in &item.unknown_children {
                        stack.push(WalkNode::Unknown(u));
                    }
                }
                MetadataChild::EbuttmDocumentMetadata(eb) => {
                    push_attrs(&mut ns, &eb.foreign_attributes);
                    register_scoped(&mut ns, eb.scoped_namespaces.as_deref().unwrap_or_default());
                    ns.add_well_known(NS_EBUTTM);
                    for c in &eb.children {
                        stack.push(WalkNode::Meta(c));
                    }
                    for u in &eb.unknown_children {
                        stack.push(WalkNode::Unknown(u));
                    }
                }
                MetadataChild::EbuttmConformsToStandard(cs) => {
                    push_attrs(&mut ns, &cs.foreign_attributes);
                    register_scoped(&mut ns, cs.scoped_namespaces.as_deref().unwrap_or_default());
                    ns.add_well_known(NS_EBUTTM);
                }
                MetadataChild::IttmAltText(alt) => {
                    push_attrs(&mut ns, &alt.foreign_attributes);
                    register_scoped(
                        &mut ns,
                        alt.scoped_namespaces.as_deref().unwrap_or_default(),
                    );
                    ns.add_well_known(NS_ITTM);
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
                register_scoped(&mut ns, n.scoped_namespaces.as_deref().unwrap_or_default());
                for u in &n.unknown_children {
                    stack.push(WalkNode::Unknown(u));
                }
            }
            WalkNode::Item(item) => {
                push_attrs(&mut ns, &item.foreign_attributes);
                register_scoped(
                    &mut ns,
                    item.scoped_namespaces.as_deref().unwrap_or_default(),
                );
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
                register_scoped(&mut ns, u.scoped_namespaces.as_deref().unwrap_or_default());
                if let (Some(prefix), Some(uri)) = (u.prefix.as_deref(), u.namespace.as_deref()) {
                    ns.add_binding(prefix, uri);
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

    // Final self-heal pass (XML NS 1.0 "last one wins"): for each prefix an
    // element re-declared mid-document, the *document-order-last* override
    // wins for every foreign node after it, including nodes whose captured
    // prefix was computed under an outer binding. Re-associate such nodes
    // (attributes, unknown elements and their subtrees) with the winning URI
    // and make sure that URI owns the prefix on `<tt>` — moving the previous
    // owner to a `ttmfallbackN` binding — so the whole document re-parses
    // with exactly the namespaces it resolved to originally (#1110/TT-W1).
    let overrides: Vec<(String, String)> = core::mem::take(&mut ns.last_wins);
    for (prefix, uri) in &overrides {
        if KEY_BINDINGS.iter().any(|(p, _)| p == prefix) {
            // The five core bindings are written unconditionally by the
            // serializer, so a foreign URI may never take one over: give it a
            // fallback binding and keep every core declaration intact.
            ns.add_fallback(uri);
            ns.scoped.retain(|(p, _)| p != prefix);
            continue;
        }
        let owner_index = ns.bindings.iter().position(|(p, _)| p == prefix);
        let wins_uri = match owner_index {
            Some(index) => {
                let previous = ns.bindings[index].1.clone();
                if previous == *uri {
                    uri.clone()
                } else {
                    // The override wins the prefix on `<tt>`. Hand whatever
                    // URI previously owned it here to a `ttmfallbackN`
                    // binding (outer-scope content still needs a binding for
                    // it), unless it already has a non-colliding one.
                    // `previous` still owns `prefix` at this point, so ask
                    // whether any *other* binding already covers it before
                    // handing it a fresh one.
                    ns.add_fallback_excluding(&previous, Some(prefix));
                    ns.bindings[index].1 = uri.clone();
                    uri.clone()
                }
            }
            None => continue,
        };
        // Drop any `scoped` re-emission for this prefix: the winning URI now
        // owns the single `<tt>` declaration (double declarations of one
        // prefix are not well-formed XML).
        ns.scoped.retain(|(p, _)| p != prefix);
        heal_last_wins(tt, prefix, &wins_uri);
    }

    ns
}
