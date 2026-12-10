use super::*;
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
pub(super) struct NamespaceMap {
    /// `(prefix, uri)` pairs in declaration order (core bindings first).
    bindings: Vec<(String, String)>,
    /// The default namespace currently in scope during serialization (`""` =
    /// none): the TT namespace from `<tt>`, temporarily replaced while writing
    /// an unprefixed unmodeled element that carries its own `xmlns`.
    default_ns: String,
    /// `xmlns:` declarations that were scoped below `<tt>` (foreign
    /// attributes or unknown elements carrying their own declarations).
    /// Re-emitted on `<tt>` so the document stays namespace-equivalent
    /// even though the original scope was narrower (TTML2 §7.2, #1110).
    scoped: Vec<(String, String)>,
    /// Scope-narrowing `xmlns:` overrides recorded in document order. XML
    /// NS 1.0 resolves a prefix on an element to the *last* matching
    /// declaration in document order, so when one prefix was overridden at
    /// several scopes the final URI per prefix is re-emitted last on `<tt>`,
    /// which makes every foreign attribute, element and text node re-parse
    /// with exactly the namespace it had originally (#1110/TT-W1).
    last_wins: Vec<(String, String)>,
}

/// The five core bindings always declared on `<tt>` (TTML2 §5.3).
pub(super) const KEY_BINDINGS: &[(&str, &str)] = &[
    ("", NS_TT),
    ("tt", NS_TT),
    ("ttp", NS_TTP),
    ("tts", NS_TTS),
    ("ttm", NS_TTM),
];

/// Namespaces the crate models with a conventional prefix, declared on
/// `<tt>` on demand whenever the document uses them (TTML2 §5.3,
/// IMSC 1.1 §4, EBU-TT-D, SMPTE-TT, XLink §9.1.5).
pub(super) const KNOWN_FOREIGN_NAMESPACES: &[(&str, &str)] = &[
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
    pub(super) fn new() -> Self {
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
    fn extra_bindings(&self) -> impl Iterator<Item = (&str, &str)> {
        self.bindings[KEY_BINDINGS.len()..]
            .iter()
            .map(|(p, u)| (p.as_str(), u.as_str()))
    }

    /// Declare a crate-modeled extension namespace under its conventional
    /// prefix (no-op if already declared or the URI is core/unknown).
    fn add_well_known(&mut self, uri: &str) {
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
    fn add_binding(&mut self, prefix: &str, uri: &str) {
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
    fn add_fallback(&mut self, uri: &str) {
        self.add_fallback_excluding(uri, None)
    }

    /// [`NamespaceMap::add_fallback`], ignoring a binding that is about to be
    /// taken over by another URI (the self-heal pass in
    /// [`collect_namespaces`] replaces a prefix's URI, so the previous owner
    /// must still get a declaration of its own even though it currently owns
    /// `exclude_prefix`).
    fn add_fallback_excluding(&mut self, uri: &str, exclude_prefix: Option<&str>) {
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
    fn add_scoped(&mut self, prefix: &str, uri: &str) {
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
    fn prefix_for(&self, uri: &str) -> Option<&str> {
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
    fn prefix_for_attr(&mut self, attr: &ForeignAttribute) -> String {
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
pub(super) struct W {
    inner: Writer<Vec<u8>>,
    compact: usize,
}

impl W {
    pub(super) fn new() -> Self {
        W {
            inner: Writer::new(Vec::new()),
            compact: 0,
        }
    }

    pub(super) fn into_inner(self) -> Vec<u8> {
        self.inner.into_inner()
    }
}

pub(super) fn emit(w: &mut W, event: Event<'_>) -> WriteOutcome {
    w.inner
        .write_event(event)
        .map_err(|e| WriteRefusal::Write(e.to_string()))
}

/// Layout whitespace (spaces/newlines) between block elements; dropped inside
/// mixed content (see [`W`]).
fn layout(w: &mut W, whitespace: &str) -> WriteOutcome {
    if w.compact > 0 {
        return Ok(());
    }
    emit(w, Event::Text(BytesText::from_escaped(whitespace)))
}

/// Two spaces per nesting level.
fn put_indent(w: &mut W, level: usize) -> WriteOutcome {
    layout(w, &"  ".repeat(level))
}

pub(super) fn put_nl(w: &mut W) -> WriteOutcome {
    layout(w, "\n")
}

/// Character data, escaped by quick-xml.
fn put_text(w: &mut W, content: &str) -> WriteOutcome {
    emit(w, Event::Text(BytesText::new(content)))
}

/// `<tag .../>` followed by a newline.
fn empty_line(w: &mut W, t: BytesStart<'_>) -> WriteOutcome {
    emit(w, Event::Empty(t))?;
    put_nl(w)
}

/// `<tag .../>` with no layout whitespace (inline content).
fn empty_inline(w: &mut W, t: BytesStart<'_>) -> WriteOutcome {
    emit(w, Event::Empty(t))
}

/// `<tag ...>` followed by a newline.
fn start_line(w: &mut W, t: BytesStart<'_>) -> WriteOutcome {
    emit(w, Event::Start(t))?;
    put_nl(w)
}

/// `<tag ...>` with no layout whitespace (inline content or a text-only body).
fn start_inline(w: &mut W, t: BytesStart<'_>) -> WriteOutcome {
    emit(w, Event::Start(t))
}

/// An indented `</tag>` followed by a newline.
fn end_line(w: &mut W, level: usize, name: &str) -> WriteOutcome {
    put_indent(w, level)?;
    end_inline_line(w, name)
}

/// `</tag>` followed by a newline (the text body before it was written inline).
fn end_inline_line(w: &mut W, name: &str) -> WriteOutcome {
    emit(w, Event::End(BytesEnd::new(name)))?;
    put_nl(w)
}

/// `</tag>` with no layout whitespace.
fn end_inline(w: &mut W, name: &str) -> WriteOutcome {
    emit(w, Event::End(BytesEnd::new(name)))
}

/// Add an attribute (value escaped by quick-xml).
fn push_attr(t: &mut BytesStart<'_>, name: &str, value: &str) {
    t.push_attribute((name, value));
}

/// Write preserved foreign attributes at the end of an element's opening
/// tag (TTML2 §7.2, #1110/TT-W1). Never skips one: an attribute whose
/// namespace is undeclared (only possible for trees built through the
/// struct API without going through `to_xml`'s collection pass) still
/// gets written under a fallback prefix.
fn serialize_ns_attrs(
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
fn serialize_xml_space(t: &mut BytesStart<'_>, space: &Option<XmlSpace>) -> WriteOutcome {
    if let Some(space) = space {
        push_attr(t, "xml:space", space.name());
    }
    Ok(())
}

/// Write `xml:base` (TTML2 §7.4, #1110/TT-W1).
fn serialize_xml_base(t: &mut BytesStart<'_>, base: &Option<String>) -> WriteOutcome {
    serialize_opt_attr(t, "xml:base", base)
}

/// Walk the whole document once in document order and build the namespace
/// map: every preserved original prefix binding is recorded (preserving the
/// spelling used in the source), and every namespace the document merely
/// *uses* (a modeled extension attribute, an IMSC/EBU/SMPTE/XLink value) is
/// declared under its conventional prefix. A preserved prefix that collides
/// with a different URI gets a `ttmfallbackN` binding so nothing is lost.
/// Iterative: span/metadata chains built via the struct API are unbounded.
pub(super) fn collect_namespaces(tt: &mut TtElement) -> NamespaceMap {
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
/// After a mid-document `xmlns:` override wins at `<tt>` scope (see the
/// self-heal pass in [`collect_namespaces`]), re-associate every preserved
/// item that *resolved* to the overridden URI through this prefix: an item
/// whose recorded prefix is `prefix` but whose captured URI differs from
/// the winner sat in the scope of the override, so re-pointing it keeps the
/// re-parsed namespaces exactly as they resolved before. Iterative: span
/// and unknown chains built via the struct API are unbounded (#1110/TT-W1).
fn heal_last_wins(tt: &mut TtElement, prefix: &str, uri: &str) {
    enum Mut<'a> {
        Tt(&'a mut TtElement),
        Head(&'a mut HeadElement),
        Body(&'a mut BodyElement),
        Div(&'a mut DivElement),
        P(&'a mut PElement),
        Span(&'a mut SpanElement),
        Image(&'a mut ImageElement),
        Audio(&'a mut AudioElement),
        Source(&'a mut SourceElement),
        Data(&'a mut DataElement),
        Style(&'a mut StyleElement),
        Meta(&'a mut MetadataChild),
        Unknown(&'a mut UnknownElement),
        Inline(&'a mut InlineContent),
    }

    fn heal_attrs(attrs: &mut [ForeignAttribute], prefix: &str, uri: &str) {
        for a in attrs {
            if a.prefix.as_deref() == Some(prefix)
                && a.namespace.as_deref() != Some(uri)
                && !a.scoped_namespaces.iter().any(|(p, _)| p == prefix)
            {
                a.namespace = Some(String::from(uri));
            }
        }
    }

    let mut stack: Vec<Mut> = alloc::vec![Mut::Tt(tt)];
    while let Some(node) = stack.pop() {
        match node {
            Mut::Tt(tt) => {
                heal_attrs(&mut tt.foreign_attributes, prefix, uri);
                for u in &mut tt.unknown_children {
                    stack.push(Mut::Unknown(u));
                }
                if let Some(head) = &mut tt.head {
                    stack.push(Mut::Head(head));
                }
                if let Some(body) = &mut tt.body {
                    stack.push(Mut::Body(body));
                }
            }
            Mut::Head(head) => {
                heal_attrs(&mut head.foreign_attributes, prefix, uri);
                for u in &mut head.unknown_children {
                    stack.push(Mut::Unknown(u));
                }
                if let Some(styling) = &mut head.styling {
                    for st in &mut styling.styles {
                        stack.push(Mut::Style(st));
                    }
                }
                for m in &mut head.metadata {
                    stack.push(Mut::Meta(m));
                }
            }
            Mut::Style(style) => {
                heal_attrs(&mut style.foreign_attributes, prefix, uri);
                for u in &mut style.unknown_children {
                    stack.push(Mut::Unknown(u));
                }
            }
            Mut::Body(body) => {
                heal_attrs(&mut body.foreign_attributes, prefix, uri);
                for u in &mut body.unknown_children {
                    stack.push(Mut::Unknown(u));
                }
                for d in &mut body.divs {
                    stack.push(Mut::Div(d));
                }
                for m in &mut body.metadata {
                    stack.push(Mut::Meta(m));
                }
            }
            Mut::Div(div) => {
                heal_attrs(&mut div.foreign_attributes, prefix, uri);
                for u in &mut div.unknown_children {
                    stack.push(Mut::Unknown(u));
                }
                for p in &mut div.paragraphs {
                    stack.push(Mut::P(p));
                }
                for img in &mut div.images {
                    stack.push(Mut::Image(img));
                }
                for a in &mut div.audio {
                    stack.push(Mut::Audio(a));
                }
                for m in &mut div.metadata {
                    stack.push(Mut::Meta(m));
                }
            }
            Mut::P(p) => {
                heal_attrs(&mut p.foreign_attributes, prefix, uri);
                for u in &mut p.unknown_children {
                    stack.push(Mut::Unknown(u));
                }
                for c in &mut p.content {
                    stack.push(Mut::Inline(c));
                }
                for m in &mut p.metadata {
                    stack.push(Mut::Meta(m));
                }
            }
            Mut::Span(span) => {
                heal_attrs(&mut span.foreign_attributes, prefix, uri);
                for u in &mut span.unknown_children {
                    stack.push(Mut::Unknown(u));
                }
                for c in &mut span.content {
                    stack.push(Mut::Inline(c));
                }
                for m in &mut span.metadata {
                    stack.push(Mut::Meta(m));
                }
            }
            Mut::Image(img) => {
                heal_attrs(&mut img.foreign_attributes, prefix, uri);
                for u in &mut img.unknown_children {
                    stack.push(Mut::Unknown(u));
                }
                for sc in &mut img.sources {
                    stack.push(Mut::Source(sc));
                }
                for m in &mut img.metadata {
                    stack.push(Mut::Meta(m));
                }
            }
            Mut::Audio(audio) => {
                heal_attrs(&mut audio.foreign_attributes, prefix, uri);
                for u in &mut audio.unknown_children {
                    stack.push(Mut::Unknown(u));
                }
                for sc in &mut audio.sources {
                    stack.push(Mut::Source(sc));
                }
                for m in &mut audio.metadata {
                    stack.push(Mut::Meta(m));
                }
            }
            Mut::Source(source) => {
                heal_attrs(&mut source.foreign_attributes, prefix, uri);
                for u in &mut source.unknown_children {
                    stack.push(Mut::Unknown(u));
                }
                if let Some(data) = &mut source.data {
                    stack.push(Mut::Data(data));
                }
                for m in &mut source.metadata {
                    stack.push(Mut::Meta(m));
                }
            }
            Mut::Data(data) => {
                heal_attrs(&mut data.foreign_attributes, prefix, uri);
                for c in &mut data.chunks {
                    heal_attrs(&mut c.foreign_attributes, prefix, uri);
                }
                for sc in &mut data.sources {
                    stack.push(Mut::Source(sc));
                }
                for m in &mut data.metadata {
                    stack.push(Mut::Meta(m));
                }
                for u in &mut data.unknown_children {
                    stack.push(Mut::Unknown(u));
                }
            }
            Mut::Inline(item) => match item {
                InlineContent::Span(span) => stack.push(Mut::Span(span)),
                InlineContent::Image(img) => stack.push(Mut::Image(img)),
                InlineContent::Audio(audio) => stack.push(Mut::Audio(audio)),
                InlineContent::Unknown(u) => stack.push(Mut::Unknown(u)),
                _ => {}
            },
            Mut::Meta(meta) => match meta {
                MetadataChild::Metadata(m) => {
                    heal_attrs(&mut m.foreign_attributes, prefix, uri);
                    for u in &mut m.unknown_children {
                        stack.push(Mut::Unknown(u));
                    }
                    for c in &mut m.children {
                        stack.push(Mut::Meta(c));
                    }
                }
                MetadataChild::Unknown(u) => stack.push(Mut::Unknown(u)),
                _ => {}
            },
            Mut::Unknown(u) => {
                if u.prefix.as_deref() == Some(prefix)
                    && u.namespace.as_deref() != Some(uri)
                    && !u
                        .scoped_namespaces
                        .as_deref()
                        .unwrap_or_default()
                        .iter()
                        .any(|(p, _)| p == prefix)
                {
                    u.namespace = Some(String::from(uri));
                }
                heal_attrs(&mut u.attributes, prefix, uri);
                for c in &mut u.children {
                    if let UnknownNode::Element(child) = c {
                        stack.push(Mut::Unknown(child));
                    }
                }
            }
        }
    }
}

// ─── Namespace collection helpers (#1110/TT-W1) ───────────────────

/// One node kind in the iterative namespace-collection walk. An explicit
/// enum (rather than `dyn`) keeps the walk allocation-light and lets every
/// element's own fields be visited without recursion.
enum WalkNode<'a> {
    Tt(&'a TtElement),
    Head(&'a HeadElement),
    Body(&'a BodyElement),
    Div(&'a DivElement),
    P(&'a PElement),
    Span(&'a SpanElement),
    Image(&'a ImageElement),
    Audio(&'a AudioElement),
    Meta(&'a MetadataChild),
    Name(&'a TtmNameElement),
    Item(&'a TtmItemElement),
    Set(&'a SetElement),
    Styling(&'a StylingElement),
    Layout(&'a LayoutElement),
    Resources(&'a ResourcesElement),
    Data(&'a DataElement),
    Font(&'a FontElement),
    Source(&'a SourceElement),
    Unknown(&'a UnknownElement),
}

/// Register every preserved attribute's `(prefix, uri)` binding.
fn push_attrs(ns: &mut NamespaceMap, attrs: &[ForeignAttribute]) {
    for attr in attrs {
        if let (Some(prefix), Some(uri)) = (attr.prefix.as_deref(), attr.namespace.as_deref()) {
            ns.add_binding(prefix, uri);
        }
        // Attributes carrying their own `xmlns:` declarations are recorded so
        // the prefixes they introduced survive to `<tt>`.
        register_scoped(ns, &attr.scoped_namespaces);
    }
}

/// Register the well-known namespaces a [`StyleAttributes`] value references
/// (a style attribute in namespace X requires `xmlns:` for X on `<tt>`).
fn style_attrs_namespaces(attrs: &StyleAttributes, ns: &mut NamespaceMap) {
    if style_attrs_use_ns(attrs, NS_TTS) {
        ns.add_well_known(NS_TTS);
    }
    if style_attrs_use_ns(attrs, NS_TTA) {
        ns.add_well_known(NS_TTA);
    }
    if style_attrs_use_ns(attrs, NS_ITTS) {
        ns.add_well_known(NS_ITTS);
    }
    if style_attrs_use_ns(attrs, NS_EBUTTS) {
        ns.add_well_known(NS_EBUTTS);
    }
}

/// Does any field of `attrs` belong to namespace `ns`? The per-URI check the
/// pre-#1110 `*_ns_needed` helpers each inlined, kept as one function.
fn style_attrs_use_ns(attrs: &StyleAttributes, ns: &str) -> bool {
    let fields: &[(&str, &Option<String>)] = &[
        (NS_TTS, &attrs.tts_background_color),
        (NS_TTS, &attrs.tts_background_clip),
        (NS_TTS, &attrs.tts_background_extent),
        (NS_TTS, &attrs.tts_background_image),
        (NS_TTS, &attrs.tts_background_origin),
        (NS_TTS, &attrs.tts_background_position),
        (NS_TTS, &attrs.tts_background_repeat),
        (NS_TTS, &attrs.tts_border),
        (NS_TTS, &attrs.tts_bpd),
        (NS_TTS, &attrs.tts_color),
        (NS_TTS, &attrs.tts_direction),
        (NS_TTS, &attrs.tts_disparity),
        (NS_TTS, &attrs.tts_display),
        (NS_TTS, &attrs.tts_display_align),
        (NS_TTS, &attrs.tts_extent),
        (NS_TTS, &attrs.tts_font_family),
        (NS_TTS, &attrs.tts_font_kerning),
        (NS_TTS, &attrs.tts_font_selection_strategy),
        (NS_TTS, &attrs.tts_font_shear),
        (NS_TTS, &attrs.tts_font_size),
        (NS_TTS, &attrs.tts_font_style),
        (NS_TTS, &attrs.tts_font_variant),
        (NS_TTS, &attrs.tts_font_weight),
        (NS_TTS, &attrs.tts_ipd),
        (NS_TTS, &attrs.tts_letter_spacing),
        (NS_TTS, &attrs.tts_line_height),
        (NS_TTS, &attrs.tts_line_shear),
        (NS_TTS, &attrs.tts_luminance_gain),
        (NS_TTS, &attrs.tts_opacity),
        (NS_TTS, &attrs.tts_origin),
        (NS_TTS, &attrs.tts_overflow),
        (NS_TTS, &attrs.tts_padding),
        (NS_TTS, &attrs.tts_position),
        (NS_TTS, &attrs.tts_ruby),
        (NS_TTS, &attrs.tts_ruby_align),
        (NS_TTS, &attrs.tts_ruby_position),
        (NS_TTS, &attrs.tts_ruby_reserve),
        (NS_TTS, &attrs.tts_shear),
        (NS_TTS, &attrs.tts_show_background),
        (NS_TTS, &attrs.tts_text_align),
        (NS_TTS, &attrs.tts_text_combine),
        (NS_TTS, &attrs.tts_text_decoration),
        (NS_TTS, &attrs.tts_text_emphasis),
        (NS_TTS, &attrs.tts_text_orientation),
        (NS_TTS, &attrs.tts_text_outline),
        (NS_TTS, &attrs.tts_text_shadow),
        (NS_TTS, &attrs.tts_unicode_bidi),
        (NS_TTS, &attrs.tts_visibility),
        (NS_TTS, &attrs.tts_wrap_option),
        (NS_TTS, &attrs.tts_writing_mode),
        (NS_TTS, &attrs.tts_z_index),
        (NS_TTA, &attrs.tta_gain),
        (NS_TTA, &attrs.tta_pan),
        (NS_TTA, &attrs.tta_pitch),
        (NS_TTA, &attrs.tta_speak),
        (NS_ITTS, &attrs.itts_forced_display),
        (NS_ITTS, &attrs.itts_fill_line_gap),
        (NS_EBUTTS, &attrs.ebutts_line_padding),
        (NS_EBUTTS, &attrs.ebutts_multi_row_align),
    ];
    fields
        .iter()
        .any(|(uri, value)| *uri == ns && value.is_some())
}

/// Record `xmlns:` declarations scoped to one element. A declaration equal to
/// an existing binding is a no-op; a different URI for an owned prefix is an
/// inner-scope override.
fn register_scoped(ns: &mut NamespaceMap, scoped: &[(String, String)]) {
    for (prefix, uri) in scoped {
        ns.add_scoped(prefix, uri);
    }
}

/// Push the inline children of a `<p>`/`<span>` onto the walk stack.
fn push_inlines<'a>(
    ns: &mut NamespaceMap,
    content: &'a [InlineContent],
    stack: &mut Vec<WalkNode<'a>>,
) {
    for item in content {
        match item {
            InlineContent::Text(_) => {}
            InlineContent::Span(span) => {
                push_attrs(ns, &span.foreign_attributes);
                style_attrs_namespaces(&span.style_attributes, ns);
                stack.push(WalkNode::Span(span));
            }
            InlineContent::Image(img) => stack.push(WalkNode::Image(img)),
            InlineContent::Audio(audio) => stack.push(WalkNode::Audio(audio)),
            InlineContent::Unknown(u) => stack.push(WalkNode::Unknown(u)),
            InlineContent::Br(br) => {
                push_attrs(ns, &br.foreign_attributes);
                style_attrs_namespaces(&br.style_attributes, ns);
            }
        }
    }
}

// ─── Element serialization ────────────────────────────────────────
//
// Every emitter takes the shared [`NamespaceMap`] so preserved foreign
// attributes and unknown subtrees can be re-emitted under the prefix
// bindings `collect_namespaces` gathered from the whole document
// (#1110/TT-W1).

/// Serialize the root `<tt>` element — TTML2 §8.1.1.
pub(super) fn serialize_tt_element(
    tt: &TtElement,
    w: &mut W,
    indent: usize,
    ns: &mut NamespaceMap,
) -> WriteOutcome {
    put_indent(w, indent)?;
    let mut t = BytesStart::new("tt");
    // The five core bindings, byte-identical to the pre-#1110 output.
    for (prefix, uri) in KEY_BINDINGS {
        if prefix.is_empty() {
            push_attr(&mut t, "xmlns", uri);
        } else {
            push_attr(&mut t, &format!("xmlns:{prefix}"), uri);
        }
    }
    // Extension and preserved bindings collected from the document.
    let extras: Vec<(String, String)> = ns
        .extra_bindings()
        .map(|(p, u)| (String::from(p), String::from(u)))
        .collect();
    for (prefix, uri) in &extras {
        push_attr(&mut t, &format!("xmlns:{prefix}"), uri);
    }
    // Scope-narrowing overrides, declared last so they win in document
    // order (XML NS 1.0 "last one wins").
    let scoped: Vec<(String, String)> = ns.scoped.clone();
    for (prefix, uri) in &scoped {
        push_attr(&mut t, &format!("xmlns:{prefix}"), uri);
    }

    serialize_opt_attr(&mut t, "xml:lang", &tt.xml_lang)?;
    serialize_opt_attr(&mut t, "xml:id", &tt.xml_id)?;
    serialize_xml_space(&mut t, &tt.xml_space)?;
    serialize_xml_base(&mut t, &tt.xml_base)?;

    serialize_opt_attr(&mut t, "ttp:timeBase", &tt.ttp_time_base)?;
    serialize_opt_attr(&mut t, "ttp:frameRate", &tt.ttp_frame_rate)?;
    serialize_opt_attr(
        &mut t,
        "ttp:frameRateMultiplier",
        &tt.ttp_frame_rate_multiplier,
    )?;
    serialize_opt_attr(&mut t, "ttp:tickRate", &tt.ttp_tick_rate)?;
    serialize_opt_attr(&mut t, "ttp:subFrameRate", &tt.ttp_sub_frame_rate)?;
    serialize_opt_attr(&mut t, "ttp:dropMode", &tt.ttp_drop_mode)?;
    serialize_opt_attr(&mut t, "ttp:markerMode", &tt.ttp_marker_mode)?;
    serialize_opt_attr(&mut t, "ttp:clockMode", &tt.ttp_clock_mode)?;
    serialize_opt_attr(&mut t, "ttp:cellResolution", &tt.ttp_cell_resolution)?;
    serialize_opt_attr(&mut t, "ttp:pixelAspectRatio", &tt.ttp_pixel_aspect_ratio)?;
    serialize_opt_attr(
        &mut t,
        "ttp:displayAspectRatio",
        &tt.ttp_display_aspect_ratio,
    )?;
    serialize_opt_attr(&mut t, "ttp:profile", &tt.ttp_profile)?;
    serialize_opt_attr(&mut t, "ttp:contentProfiles", &tt.ttp_content_profiles)?;
    serialize_opt_attr(
        &mut t,
        "ttp:contentProfileCombination",
        &tt.ttp_content_profile_combination,
    )?;
    serialize_opt_attr(&mut t, "ttp:processorProfiles", &tt.ttp_processor_profiles)?;
    serialize_opt_attr(
        &mut t,
        "ttp:processorProfileCombination",
        &tt.ttp_processor_profile_combination,
    )?;
    serialize_opt_attr(
        &mut t,
        "ttp:inferProcessorProfileMethod",
        &tt.ttp_infer_processor_profile_method,
    )?;
    serialize_opt_attr(
        &mut t,
        "ttp:inferProcessorProfileSource",
        &tt.ttp_infer_processor_profile_source,
    )?;
    serialize_opt_attr(
        &mut t,
        "ttp:permitFeatureNarrowing",
        &tt.ttp_permit_feature_narrowing,
    )?;
    serialize_opt_attr(
        &mut t,
        "ttp:permitFeatureWidening",
        &tt.ttp_permit_feature_widening,
    )?;
    serialize_opt_attr(&mut t, "ttp:validation", &tt.ttp_validation)?;
    serialize_opt_attr(&mut t, "ttp:validationAction", &tt.ttp_validation_action)?;

    serialize_opt_attr(&mut t, "tts:extent", &tt.tts_extent)?;
    serialize_opt_attr(&mut t, "ittp:activeArea", &tt.ittp_active_area)?;
    serialize_opt_attr(&mut t, "ittp:aspectRatio", &tt.ittp_aspect_ratio)?;
    serialize_opt_attr(
        &mut t,
        "ittp:progressivelyDecodable",
        &tt.ittp_progressively_decodable,
    )?;

    serialize_ns_attrs(&mut t, &tt.foreign_attributes, ns)?;
    start_line(w, t)?;

    if let Some(ref head) = tt.head {
        serialize_head_element(head, w, indent + 1, ns)?;
    }
    if let Some(ref body) = tt.body {
        serialize_body_element(body, w, indent + 1, ns)?;
    }
    for unknown in &tt.unknown_children {
        serialize_unknown_element(unknown, w, indent + 1, ns)?;
    }

    end_line(w, indent, "tt")
}

/// Serialize a preserved foreign subtree (§7.2/§7.3, #1110/TT-W1).
fn serialize_unknown_element(
    elem: &UnknownElement,
    w: &mut W,
    indent: usize,
    ns: &mut NamespaceMap,
) -> WriteOutcome {
    let mut name = match elem.prefix.as_deref() {
        Some(prefix) if !prefix.is_empty() => format!("{prefix}:{}", elem.local_name),
        _ => elem.local_name.clone(),
    };
    // The element's own scope declarations are mirrored into the map so any
    // descendant using one of its prefixes resolves (#1110/TT-W1).
    let scoped = elem.scoped_namespaces.clone().unwrap_or_default();
    register_scoped(ns, &scoped);
    if let (Some(prefix), Some(uri)) = (elem.prefix.as_deref(), elem.namespace.as_deref())
        && !prefix.is_empty()
    {
        ns.add_binding(prefix, uri);
        let usable = ns.bindings.iter().any(|(p, u)| p == prefix && u == uri);
        if !usable {
            // The original prefix now belongs to a different URI (or is a core
            // binding): write the element name under a prefix that actually
            // resolves to its namespace instead of silently changing it.
            if ns.prefix_for(uri).is_none() {
                ns.add_fallback(uri);
            }
            if let Some(bound) = ns.prefix_for(uri) {
                name = format!("{bound}:{}", elem.local_name);
            }
        }
    }

    put_indent(w, indent)?;
    let mut t = BytesStart::new(name.as_str());
    // An unprefixed element is in the *default* namespace; if that is not the
    // one currently in scope (`<tt>` declares the TT namespace) it needs its
    // own `xmlns`, or it would silently change namespace on output.
    let saved_default = ns.default_ns.clone();
    if elem.prefix.as_deref().is_none_or(str::is_empty) {
        let want = elem.namespace.as_deref().unwrap_or("");
        if ns.default_ns != want {
            push_attr(&mut t, "xmlns", want);
            ns.default_ns = String::from(want);
        }
    }
    serialize_ns_attrs(&mut t, &elem.attributes, ns)?;
    if elem.children.is_empty() {
        empty_line(w, t)?;
        ns.default_ns = saved_default;
        return Ok(());
    }
    let has_element_child = elem
        .children
        .iter()
        .any(|c| matches!(c, UnknownNode::Element(_)));
    let has_text = elem
        .children
        .iter()
        .any(|c| matches!(c, UnknownNode::Text(t) if !t.trim().is_empty()));
    if has_element_child && has_text {
        // Mixed content: character data is significant, so write the children
        // verbatim with no layout whitespace around or between them (the
        // trimming/indenting form below would alter the text).
        start_inline(w, t)?;
        w.compact += 1;
        for child in &elem.children {
            match child {
                UnknownNode::Element(e) => serialize_unknown_element(e, w, 0, ns)?,
                UnknownNode::Text(text) => put_text(w, text)?,
            }
        }
        w.compact -= 1;
        end_inline_line(w, &name)?;
        ns.default_ns = saved_default;
        return Ok(());
    }
    if !has_element_child {
        // Text-only subtree: keep it on one line so no spurious whitespace
        // text node is introduced.
        start_inline(w, t)?;
        for child in &elem.children {
            if let UnknownNode::Text(t) = child {
                put_text(w, t)?;
            }
        }
        end_inline_line(w, &name)?;
        ns.default_ns = saved_default;
        return Ok(());
    }
    start_line(w, t)?;
    for child in &elem.children {
        match child {
            UnknownNode::Element(e) => serialize_unknown_element(e, w, indent + 1, ns)?,
            UnknownNode::Text(t) => {
                let text = t.trim();
                if text.is_empty() {
                    continue;
                }
                put_indent(w, indent + 1)?;
                put_text(w, text)?;
                put_nl(w)?;
            }
        }
    }
    end_line(w, indent, &name)?;
    ns.default_ns = saved_default;
    Ok(())
}

/// Serialize `<head>` — TTML2 §8.1.2.
fn serialize_head_element(
    head: &HeadElement,
    w: &mut W,
    indent: usize,
    ns: &mut NamespaceMap,
) -> WriteOutcome {
    put_indent(w, indent)?;
    let mut t = BytesStart::new("head");
    serialize_opt_attr(&mut t, "xml:id", &head.xml_id)?;
    serialize_opt_attr(&mut t, "xml:lang", &head.xml_lang)?;
    serialize_xml_space(&mut t, &head.xml_space)?;
    serialize_xml_base(&mut t, &head.xml_base)?;
    serialize_ns_attrs(&mut t, &head.foreign_attributes, ns)?;
    start_line(w, t)?;

    for meta in &head.metadata {
        serialize_metadata_child(meta, w, indent + 1, ns)?;
    }
    if let Some(ref styling) = head.styling {
        serialize_styling_element(styling, w, indent + 1, ns)?;
    }
    if let Some(ref layout) = head.layout {
        serialize_layout_element(layout, w, indent + 1, ns)?;
    }
    if let Some(ref resources) = head.resources {
        serialize_resources_element(resources, w, indent + 1, ns)?;
    }
    for unknown in &head.unknown_children {
        serialize_unknown_element(unknown, w, indent + 1, ns)?;
    }

    end_line(w, indent, "head")
}

/// Serialize `<body>` — TTML2 §8.1.3.
fn serialize_body_element(
    body: &BodyElement,
    w: &mut W,
    indent: usize,
    ns: &mut NamespaceMap,
) -> WriteOutcome {
    put_indent(w, indent)?;
    let mut t = BytesStart::new("body");
    serialize_common_timing_attrs(
        &mut t,
        body.begin.as_deref(),
        body.dur.as_deref(),
        body.end.as_deref(),
        body.time_container.as_deref(),
    )?;
    serialize_opt_attr(&mut t, "region", &body.region)?;
    serialize_opt_attr(&mut t, "style", &body.style)?;
    serialize_opt_attr(&mut t, "animate", &body.animate)?;
    serialize_opt_attr(&mut t, "condition", &body.condition)?;
    serialize_style_attrs(&body.style_attributes, &mut t)?;
    serialize_opt_attr(&mut t, "xml:id", &body.xml_id)?;
    serialize_opt_attr(&mut t, "xml:lang", &body.xml_lang)?;
    serialize_xml_space(&mut t, &body.xml_space)?;
    serialize_xml_base(&mut t, &body.xml_base)?;
    serialize_ns_attrs(&mut t, &body.foreign_attributes, ns)?;

    let has_children = !body.divs.is_empty()
        || !body.metadata.is_empty()
        || !body.animations.is_empty()
        || !body.unknown_children.is_empty();
    if !has_children {
        empty_line(w, t)?;
        return Ok(());
    }
    start_line(w, t)?;
    for meta in &body.metadata {
        serialize_metadata_child(meta, w, indent + 1, ns)?;
    }
    for anim in &body.animations {
        serialize_animation_child(anim, w, indent + 1, ns)?;
    }
    for div in &body.divs {
        serialize_div_element(div, w, indent + 1, ns)?;
    }
    for unknown in &body.unknown_children {
        serialize_unknown_element(unknown, w, indent + 1, ns)?;
    }
    end_line(w, indent, "body")
}

/// Serialize `<div>` — TTML2 §8.1.4.
fn serialize_div_element(
    div: &DivElement,
    w: &mut W,
    indent: usize,
    ns: &mut NamespaceMap,
) -> WriteOutcome {
    put_indent(w, indent)?;
    let mut t = BytesStart::new("div");
    serialize_common_timing_attrs(
        &mut t,
        div.begin.as_deref(),
        div.dur.as_deref(),
        div.end.as_deref(),
        div.time_container.as_deref(),
    )?;
    serialize_opt_attr(&mut t, "region", &div.region)?;
    serialize_opt_attr(&mut t, "style", &div.style)?;
    serialize_opt_attr(&mut t, "animate", &div.animate)?;
    serialize_opt_attr(&mut t, "condition", &div.condition)?;
    serialize_style_attrs(&div.style_attributes, &mut t)?;
    serialize_opt_attr(&mut t, "smpte:backgroundImage", &div.smpte_background_image)?;
    serialize_opt_attr(&mut t, "xml:id", &div.xml_id)?;
    serialize_opt_attr(&mut t, "xml:lang", &div.xml_lang)?;
    serialize_xml_space(&mut t, &div.xml_space)?;
    serialize_xml_base(&mut t, &div.xml_base)?;
    serialize_ns_attrs(&mut t, &div.foreign_attributes, ns)?;

    let has_children = !div.paragraphs.is_empty()
        || !div.images.is_empty()
        || !div.audio.is_empty()
        || !div.metadata.is_empty()
        || !div.animations.is_empty()
        || !div.unknown_children.is_empty();
    if !has_children {
        empty_line(w, t)?;
        return Ok(());
    }
    start_line(w, t)?;
    for meta in &div.metadata {
        serialize_metadata_child(meta, w, indent + 1, ns)?;
    }
    for anim in &div.animations {
        serialize_animation_child(anim, w, indent + 1, ns)?;
    }
    for p in &div.paragraphs {
        serialize_p_element(p, w, indent + 1, ns)?;
    }
    for img in &div.images {
        serialize_image_element(img, w, indent + 1, ns)?;
    }
    for audio in &div.audio {
        serialize_audio_element(audio, w, indent + 1, ns)?;
    }
    for unknown in &div.unknown_children {
        serialize_unknown_element(unknown, w, indent + 1, ns)?;
    }
    end_line(w, indent, "div")
}

/// Serialize `<p>` — TTML2 §8.1.5.
///
/// Content children are written by an iterative walk (see
/// [`serialize_inline_content`]) so a `<span>` chain built through the struct
/// API cannot overflow the stack; metadata/animation children are hoisted
/// before the inline content, glued to the opening tag so no whitespace text
/// node appears where the source had none.
fn serialize_p_element(
    p: &PElement,
    w: &mut W,
    indent: usize,
    ns: &mut NamespaceMap,
) -> WriteOutcome {
    put_indent(w, indent)?;
    let mut t = BytesStart::new("p");
    serialize_common_timing_attrs(
        &mut t,
        p.begin.as_deref(),
        p.dur.as_deref(),
        p.end.as_deref(),
        p.time_container.as_deref(),
    )?;
    serialize_opt_attr(&mut t, "region", &p.region)?;
    serialize_opt_attr(&mut t, "style", &p.style)?;
    serialize_opt_attr(&mut t, "animate", &p.animate)?;
    serialize_opt_attr(&mut t, "condition", &p.condition)?;
    serialize_style_attrs(&p.style_attributes, &mut t)?;
    serialize_opt_attr(&mut t, "xml:id", &p.xml_id)?;
    serialize_opt_attr(&mut t, "xml:lang", &p.xml_lang)?;
    serialize_xml_space(&mut t, &p.xml_space)?;
    serialize_xml_base(&mut t, &p.xml_base)?;
    serialize_ns_attrs(&mut t, &p.foreign_attributes, ns)?;

    let has_children = !p.content.is_empty()
        || !p.metadata.is_empty()
        || !p.animations.is_empty()
        || !p.unknown_children.is_empty();
    if !has_children {
        empty_line(w, t)?;
        return Ok(());
    }
    start_inline(w, t)?;
    // Inside `<p>` no layout whitespace may be written: the text nodes there
    // are significant (`xml:space`), so a hoisted `<metadata>` must not gain a
    // newline/indent text node (#1110/TT-W1).
    w.compact += 1;
    for meta in &p.metadata {
        serialize_metadata_child(meta, w, indent + 1, ns)?;
    }
    for anim in &p.animations {
        serialize_animation_child(anim, w, indent + 1, ns)?;
    }
    for item in &p.content {
        serialize_inline_content(item, w, ns)?;
    }
    for unknown in &p.unknown_children {
        serialize_unknown_element(unknown, w, indent + 1, ns)?;
    }
    w.compact -= 1;
    end_inline_line(w, "p")
}

/// Serialize inline content (text, `<span>`, `<br>`, `<image>`, `<audio>`).
///
/// Iterative (explicit stack), not recursive: a `<span>` chain built via the
/// struct API can nest far deeper than `MAX_NESTING_DEPTH` (which only bounds
/// `Document::parse_str`), and a recursive walk would overflow the stack.
fn serialize_inline_content(
    content: &InlineContent,
    w: &mut W,
    ns: &mut NamespaceMap,
) -> WriteOutcome {
    enum Frame<'a> {
        Node(&'a InlineContent),
        Unknown(&'a UnknownElement),
        Close(&'static str),
    }

    let mut stack: Vec<Frame> = alloc::vec![Frame::Node(content)];
    while let Some(frame) = stack.pop() {
        match frame {
            Frame::Node(InlineContent::Text(text)) => {
                put_text(w, text)?;
            }
            Frame::Node(InlineContent::Span(span)) => {
                let mut t = BytesStart::new("span");
                serialize_common_timing_attrs(
                    &mut t,
                    span.begin.as_deref(),
                    span.dur.as_deref(),
                    span.end.as_deref(),
                    span.time_container.as_deref(),
                )?;
                serialize_opt_attr(&mut t, "region", &span.region)?;
                serialize_opt_attr(&mut t, "style", &span.style)?;
                serialize_opt_attr(&mut t, "animate", &span.animate)?;
                serialize_opt_attr(&mut t, "condition", &span.condition)?;
                serialize_style_attrs(&span.style_attributes, &mut t)?;
                serialize_opt_attr(&mut t, "xml:id", &span.xml_id)?;
                serialize_opt_attr(&mut t, "xml:lang", &span.xml_lang)?;
                serialize_xml_space(&mut t, &span.xml_space)?;
                serialize_xml_base(&mut t, &span.xml_base)?;
                serialize_ns_attrs(&mut t, &span.foreign_attributes, ns)?;

                let has_children = !span.content.is_empty()
                    || !span.metadata.is_empty()
                    || !span.animations.is_empty()
                    || !span.unknown_children.is_empty();
                if !has_children {
                    empty_inline(w, t)?;
                } else {
                    start_inline(w, t)?;
                    stack.push(Frame::Close("span"));
                    // `unknown_children` (struct-built trees; a parsed span keeps
                    // unmodeled children in `content`) follow the content.
                    for u in span.unknown_children.iter().rev() {
                        stack.push(Frame::Unknown(u));
                    }
                    for item in span.content.iter().rev() {
                        stack.push(Frame::Node(item));
                    }
                    // Metadata and animation children are hoisted before the
                    // inline content, like `<p>`'s, and were previously dropped
                    // on serialize (#1110/TT-W2).
                    for meta in &span.metadata {
                        serialize_metadata_child(meta, w, 0, ns)?;
                    }
                    for anim in &span.animations {
                        serialize_animation_child(anim, w, 0, ns)?;
                    }
                }
            }
            Frame::Node(InlineContent::Br(br)) => {
                let mut t = BytesStart::new("br");
                serialize_opt_attr(&mut t, "style", &br.style)?;
                serialize_opt_attr(&mut t, "condition", &br.condition)?;
                serialize_opt_attr(&mut t, "ttm:role", &br.ttm_role)?;
                serialize_opt_attr(&mut t, "ttm:roleSource", &br.ttm_role_source)?;
                serialize_opt_attr(&mut t, "xml:id", &br.xml_id)?;
                serialize_opt_attr(&mut t, "xml:lang", &br.xml_lang)?;
                serialize_xml_space(&mut t, &br.xml_space)?;
                serialize_xml_base(&mut t, &br.xml_base)?;
                serialize_style_attrs(&br.style_attributes, &mut t)?;
                serialize_ns_attrs(&mut t, &br.foreign_attributes, ns)?;
                empty_inline(w, t)?;
            }
            Frame::Node(InlineContent::Image(img)) => {
                serialize_inline_image(img, w, ns)?;
            }
            Frame::Node(InlineContent::Audio(audio)) => {
                serialize_inline_audio(audio, w, ns)?;
            }
            Frame::Node(InlineContent::Unknown(unknown)) => {
                serialize_unknown_element(unknown, w, 0, ns)?;
            }
            Frame::Unknown(unknown) => {
                serialize_unknown_element(unknown, w, 0, ns)?;
            }
            Frame::Close(tag) => {
                end_inline(w, tag)?;
            }
        }
    }
    Ok(())
}

/// Inline `<image>`: same attributes as the block form, written on one line
/// (it is inline content of `<p>`/`<span>` — TTML2 §9.1.5).
fn serialize_inline_image(image: &ImageElement, w: &mut W, ns: &mut NamespaceMap) -> WriteOutcome {
    let mut t = BytesStart::new("image");
    serialize_image_attrs(image, &mut t, ns)?;
    empty_inline(w, t)
}

/// Inline `<audio>`: attributes plus optional character data (§9.1.1).
fn serialize_inline_audio(audio: &AudioElement, w: &mut W, ns: &mut NamespaceMap) -> WriteOutcome {
    let mut t = BytesStart::new("audio");
    serialize_audio_attrs(audio, &mut t, ns)?;
    match audio.text.as_deref() {
        Some(text) if !text.is_empty() => {
            start_inline(w, t)?;
            put_text(w, text)?;
            end_inline(w, "audio")
        }
        _ => empty_inline(w, t),
    }
}

/// The `<image>` attribute set, shared by the block and inline forms.
fn serialize_image_attrs(
    image: &ImageElement,
    t: &mut BytesStart<'_>,
    ns: &mut NamespaceMap,
) -> WriteOutcome {
    serialize_common_timing_attrs(
        t,
        image.begin.as_deref(),
        image.dur.as_deref(),
        image.end.as_deref(),
        image.time_container.as_deref(),
    )?;
    serialize_opt_attr(t, "region", &image.region)?;
    serialize_opt_attr(t, "style", &image.style)?;
    serialize_opt_attr(t, "animate", &image.animate)?;
    serialize_opt_attr(t, "condition", &image.condition)?;
    serialize_opt_attr(t, "ttm:role", &image.ttm_role)?;
    serialize_opt_attr(t, "ttm:roleSource", &image.ttm_role_source)?;
    serialize_opt_attr(t, "src", &image.src)?;
    serialize_opt_attr(t, "type", &image.type_)?;
    // `tts:extent` lives in its own field on ImageElement; skip the copy in
    // `style_attributes` so it is never written twice.
    serialize_opt_attr(t, "tts:extent", &image.tts_extent)?;
    serialize_style_attrs_skip_extent(&image.style_attributes, t)?;
    serialize_opt_attr(t, "xlink:href", &image.xlink_href)?;
    serialize_opt_attr(t, "xlink:role", &image.xlink_role)?;
    serialize_opt_attr(t, "xlink:arcrole", &image.xlink_arcrole)?;
    serialize_opt_attr(t, "xlink:title", &image.xlink_title)?;
    serialize_opt_attr(t, "xlink:show", &image.xlink_show)?;
    serialize_opt_attr(t, "xml:id", &image.xml_id)?;
    serialize_opt_attr(t, "xml:lang", &image.xml_lang)?;
    serialize_xml_space(t, &image.xml_space)?;
    serialize_xml_base(t, &image.xml_base)?;
    serialize_ns_attrs(t, &image.foreign_attributes, ns)
}

/// The `<audio>` attribute set, shared by the block and inline forms.
fn serialize_audio_attrs(
    audio: &AudioElement,
    t: &mut BytesStart<'_>,
    ns: &mut NamespaceMap,
) -> WriteOutcome {
    serialize_common_timing_attrs(
        t,
        audio.begin.as_deref(),
        audio.dur.as_deref(),
        audio.end.as_deref(),
        audio.time_container.as_deref(),
    )?;
    serialize_opt_attr(t, "clipBegin", &audio.clip_begin)?;
    serialize_opt_attr(t, "clipEnd", &audio.clip_end)?;
    serialize_opt_attr(t, "region", &audio.region)?;
    serialize_opt_attr(t, "style", &audio.style)?;
    serialize_opt_attr(t, "animate", &audio.animate)?;
    serialize_opt_attr(t, "condition", &audio.condition)?;
    serialize_opt_attr(t, "ttm:role", &audio.ttm_role)?;
    serialize_opt_attr(t, "ttm:roleSource", &audio.ttm_role_source)?;
    serialize_opt_attr(t, "src", &audio.src)?;
    serialize_opt_attr(t, "type", &audio.type_)?;
    serialize_style_attrs(&audio.style_attributes, t)?;
    serialize_opt_attr(t, "xml:id", &audio.xml_id)?;
    serialize_opt_attr(t, "xml:lang", &audio.xml_lang)?;
    serialize_xml_space(t, &audio.xml_space)?;
    serialize_xml_base(t, &audio.xml_base)?;
    serialize_ns_attrs(t, &audio.foreign_attributes, ns)
}

/// Serialize an `<image>` child of `<div>`/`<resources>` (TTML2 §9.1.5).
fn serialize_image_element(
    image: &ImageElement,
    w: &mut W,
    indent: usize,
    ns: &mut NamespaceMap,
) -> WriteOutcome {
    put_indent(w, indent)?;
    let mut t = BytesStart::new("image");
    serialize_image_attrs(image, &mut t, ns)?;

    let has_children = !image.metadata.is_empty()
        || !image.animations.is_empty()
        || !image.sources.is_empty()
        || !image.unknown_children.is_empty();
    if !has_children {
        empty_line(w, t)?;
        return Ok(());
    }
    start_line(w, t)?;
    for meta in &image.metadata {
        serialize_metadata_child(meta, w, indent + 1, ns)?;
    }
    for anim in &image.animations {
        serialize_animation_child(anim, w, indent + 1, ns)?;
    }
    for src in &image.sources {
        serialize_source_element(src, w, indent + 1, ns)?;
    }
    for unknown in &image.unknown_children {
        serialize_unknown_element(unknown, w, indent + 1, ns)?;
    }
    end_line(w, indent, "image")
}

/// Serialize an `<audio>` child of `<div>`/`<resources>` (TTML2 §9.1.1).
fn serialize_audio_element(
    audio: &AudioElement,
    w: &mut W,
    indent: usize,
    ns: &mut NamespaceMap,
) -> WriteOutcome {
    put_indent(w, indent)?;
    let mut t = BytesStart::new("audio");
    serialize_audio_attrs(audio, &mut t, ns)?;

    let has_element_children = !audio.metadata.is_empty()
        || !audio.animations.is_empty()
        || !audio.sources.is_empty()
        || !audio.unknown_children.is_empty();
    match (audio.text.as_deref(), has_element_children) {
        (None, false) => empty_line(w, t),
        (Some(""), false) => empty_line(w, t),
        (Some(text), false) => {
            start_inline(w, t)?;
            put_text(w, text)?;
            end_inline_line(w, "audio")
        }
        (None, true) => {
            start_line(w, t)?;
            for meta in &audio.metadata {
                serialize_metadata_child(meta, w, indent + 1, ns)?;
            }
            for anim in &audio.animations {
                serialize_animation_child(anim, w, indent + 1, ns)?;
            }
            for src in &audio.sources {
                serialize_source_element(src, w, indent + 1, ns)?;
            }
            for unknown in &audio.unknown_children {
                serialize_unknown_element(unknown, w, indent + 1, ns)?;
            }
            end_line(w, indent, "audio")
        }
        (Some(text), true) => {
            start_line(w, t)?;
            if !text.trim().is_empty() {
                put_indent(w, indent + 1)?;
                put_text(w, text.trim())?;
                put_nl(w)?;
            }
            for meta in &audio.metadata {
                serialize_metadata_child(meta, w, indent + 1, ns)?;
            }
            for anim in &audio.animations {
                serialize_animation_child(anim, w, indent + 1, ns)?;
            }
            for src in &audio.sources {
                serialize_source_element(src, w, indent + 1, ns)?;
            }
            for unknown in &audio.unknown_children {
                serialize_unknown_element(unknown, w, indent + 1, ns)?;
            }
            end_line(w, indent, "audio")
        }
    }
}

/// Serialize `<resources>` — TTML2 §9.1.6.
fn serialize_resources_element(
    resources: &ResourcesElement,
    w: &mut W,
    indent: usize,
    ns: &mut NamespaceMap,
) -> WriteOutcome {
    put_indent(w, indent)?;
    let mut t = BytesStart::new("resources");
    serialize_opt_attr(&mut t, "xml:id", &resources.xml_id)?;
    serialize_opt_attr(&mut t, "xml:lang", &resources.xml_lang)?;
    serialize_xml_space(&mut t, &resources.xml_space)?;
    serialize_xml_base(&mut t, &resources.xml_base)?;
    serialize_ns_attrs(&mut t, &resources.foreign_attributes, ns)?;
    start_line(w, t)?;
    for meta in &resources.metadata {
        serialize_metadata_child(meta, w, indent + 1, ns)?;
    }
    for data in &resources.data {
        serialize_data_element(data, w, indent + 1, ns)?;
    }
    for img in &resources.images {
        serialize_image_element(img, w, indent + 1, ns)?;
    }
    for audio in &resources.audio {
        serialize_audio_element(audio, w, indent + 1, ns)?;
    }
    for font in &resources.fonts {
        serialize_font_element(font, w, indent + 1, ns)?;
    }
    for unknown in &resources.unknown_children {
        serialize_unknown_element(unknown, w, indent + 1, ns)?;
    }
    end_line(w, indent, "resources")
}

/// Serialize `<data>` — TTML2 §9.1.3 (inline text, `chunk`+, or `source`+).
fn serialize_data_element(
    data: &DataElement,
    w: &mut W,
    indent: usize,
    ns: &mut NamespaceMap,
) -> WriteOutcome {
    put_indent(w, indent)?;
    let mut t = BytesStart::new("data");
    serialize_opt_attr(&mut t, "xml:id", &data.xml_id)?;
    serialize_opt_attr(&mut t, "xml:lang", &data.xml_lang)?;
    serialize_xml_space(&mut t, &data.xml_space)?;
    serialize_xml_base(&mut t, &data.xml_base)?;
    serialize_opt_attr(&mut t, "condition", &data.condition)?;
    serialize_opt_attr(&mut t, "encoding", &data.encoding)?;
    serialize_opt_attr(&mut t, "format", &data.format)?;
    serialize_opt_attr(&mut t, "length", &data.length)?;
    serialize_opt_attr(&mut t, "src", &data.src)?;
    serialize_opt_attr(&mut t, "type", &data.type_)?;
    serialize_opt_attr(&mut t, "ttm:role", &data.ttm_role)?;
    serialize_opt_attr(&mut t, "ttm:roleSource", &data.ttm_role_source)?;
    serialize_ns_attrs(&mut t, &data.foreign_attributes, ns)?;

    let has_element_children = !data.metadata.is_empty()
        || !data.chunks.is_empty()
        || !data.sources.is_empty()
        || !data.unknown_children.is_empty();
    let has_text = data.text.as_deref().is_some_and(|t| !t.is_empty());
    if !has_element_children && !has_text {
        empty_line(w, t)?;
        return Ok(());
    }
    if !has_element_children {
        start_inline(w, t)?;
        put_text(w, data.text.as_deref().unwrap_or(""))?;
        end_inline_line(w, "data")?;
        return Ok(());
    }
    start_line(w, t)?;
    if let Some(text) = data.text.as_deref().filter(|t| !t.trim().is_empty()) {
        put_indent(w, indent + 1)?;
        put_text(w, text.trim())?;
        put_nl(w)?;
    }
    for meta in &data.metadata {
        serialize_metadata_child(meta, w, indent + 1, ns)?;
    }
    for chunk in &data.chunks {
        serialize_chunk_element(chunk, w, indent + 1, ns)?;
    }
    for src in &data.sources {
        serialize_source_element(src, w, indent + 1, ns)?;
    }
    for unknown in &data.unknown_children {
        serialize_unknown_element(unknown, w, indent + 1, ns)?;
    }
    end_line(w, indent, "data")
}

/// Serialize `<chunk>` — TTML2 §9.1.2.
fn serialize_chunk_element(
    chunk: &ChunkElement,
    w: &mut W,
    indent: usize,
    ns: &mut NamespaceMap,
) -> WriteOutcome {
    put_indent(w, indent)?;
    let mut t = BytesStart::new("chunk");
    serialize_opt_attr(&mut t, "xml:id", &chunk.xml_id)?;
    serialize_xml_base(&mut t, &chunk.xml_base)?;
    serialize_opt_attr(&mut t, "condition", &chunk.condition)?;
    serialize_opt_attr(&mut t, "encoding", &chunk.encoding)?;
    serialize_opt_attr(&mut t, "length", &chunk.length)?;
    serialize_ns_attrs(&mut t, &chunk.foreign_attributes, ns)?;
    match chunk.text.as_deref() {
        Some(text) if !text.is_empty() => {
            start_inline(w, t)?;
            put_text(w, text)?;
            end_inline_line(w, "chunk")
        }
        _ => empty_line(w, t),
    }
}

/// Serialize `<font>` — TTML2 §9.1.4.
fn serialize_font_element(
    font: &FontElement,
    w: &mut W,
    indent: usize,
    ns: &mut NamespaceMap,
) -> WriteOutcome {
    put_indent(w, indent)?;
    let mut t = BytesStart::new("font");
    serialize_opt_attr(&mut t, "xml:id", &font.xml_id)?;
    serialize_opt_attr(&mut t, "xml:lang", &font.xml_lang)?;
    serialize_xml_space(&mut t, &font.xml_space)?;
    serialize_xml_base(&mut t, &font.xml_base)?;
    serialize_opt_attr(&mut t, "condition", &font.condition)?;
    serialize_opt_attr(&mut t, "family", &font.family)?;
    serialize_opt_attr(&mut t, "range", &font.range)?;
    serialize_opt_attr(&mut t, "style", &font.style_)?;
    serialize_opt_attr(&mut t, "src", &font.src)?;
    serialize_opt_attr(&mut t, "type", &font.type_)?;
    serialize_opt_attr(&mut t, "weight", &font.weight)?;
    serialize_opt_attr(&mut t, "ttm:role", &font.ttm_role)?;
    serialize_opt_attr(&mut t, "ttm:roleSource", &font.ttm_role_source)?;
    serialize_ns_attrs(&mut t, &font.foreign_attributes, ns)?;

    let has_children = !font.metadata.is_empty()
        || !font.animations.is_empty()
        || !font.sources.is_empty()
        || !font.unknown_children.is_empty();
    if !has_children {
        empty_line(w, t)?;
        return Ok(());
    }
    start_line(w, t)?;
    for meta in &font.metadata {
        serialize_metadata_child(meta, w, indent + 1, ns)?;
    }
    for anim in &font.animations {
        serialize_animation_child(anim, w, indent + 1, ns)?;
    }
    for src in &font.sources {
        serialize_source_element(src, w, indent + 1, ns)?;
    }
    for unknown in &font.unknown_children {
        serialize_unknown_element(unknown, w, indent + 1, ns)?;
    }
    end_line(w, indent, "font")
}

/// Serialize `<source>` — TTML2 §9.1.7.
fn serialize_source_element(
    source: &SourceElement,
    w: &mut W,
    indent: usize,
    ns: &mut NamespaceMap,
) -> WriteOutcome {
    put_indent(w, indent)?;
    let mut t = BytesStart::new("source");
    serialize_opt_attr(&mut t, "xml:id", &source.xml_id)?;
    serialize_opt_attr(&mut t, "xml:lang", &source.xml_lang)?;
    serialize_xml_space(&mut t, &source.xml_space)?;
    serialize_xml_base(&mut t, &source.xml_base)?;
    serialize_opt_attr(&mut t, "condition", &source.condition)?;
    serialize_opt_attr(&mut t, "format", &source.format)?;
    serialize_opt_attr(&mut t, "src", &source.src)?;
    serialize_opt_attr(&mut t, "type", &source.type_)?;
    serialize_opt_attr(&mut t, "ttm:role", &source.ttm_role)?;
    serialize_opt_attr(&mut t, "ttm:roleSource", &source.ttm_role_source)?;
    serialize_ns_attrs(&mut t, &source.foreign_attributes, ns)?;

    let has_children =
        !source.metadata.is_empty() || source.data.is_some() || !source.unknown_children.is_empty();
    if !has_children {
        empty_line(w, t)?;
        return Ok(());
    }
    start_line(w, t)?;
    for meta in &source.metadata {
        serialize_metadata_child(meta, w, indent + 1, ns)?;
    }
    if let Some(ref data) = source.data {
        serialize_data_element(data, w, indent + 1, ns)?;
    }
    for unknown in &source.unknown_children {
        serialize_unknown_element(unknown, w, indent + 1, ns)?;
    }
    end_line(w, indent, "source")
}

/// Serialize a metadata child — TTML2 §14.1.
///
/// Iterative (explicit stack), not recursive: `<metadata>` and
/// `<ebuttm:documentMetadata>` can nest far deeper than `MAX_NESTING_DEPTH`
/// once built via the struct API.
fn serialize_metadata_child(
    child: &MetadataChild,
    w: &mut W,
    indent: usize,
    ns: &mut NamespaceMap,
) -> WriteOutcome {
    enum Frame<'a> {
        Node(&'a MetadataChild, usize),
        Unknown(&'a UnknownElement, usize),
        Close(&'static str, usize),
    }

    let mut stack: Vec<Frame> = alloc::vec![Frame::Node(child, indent)];
    while let Some(frame) = stack.pop() {
        match frame {
            Frame::Node(MetadataChild::Metadata(m), depth) => {
                put_indent(w, depth)?;
                let mut t = BytesStart::new("metadata");
                serialize_opt_attr(&mut t, "xml:id", &m.xml_id)?;
                serialize_opt_attr(&mut t, "xml:lang", &m.xml_lang)?;
                serialize_xml_space(&mut t, &m.xml_space)?;
                serialize_xml_base(&mut t, &m.xml_base)?;
                serialize_opt_attr(&mut t, "condition", &m.condition)?;
                serialize_ns_attrs(&mut t, &m.foreign_attributes, ns)?;
                let scoped = m.scoped_namespaces.clone().unwrap_or_default();
                register_scoped(ns, &scoped);
                let has_children = !m.children.is_empty() || !m.unknown_children.is_empty();
                if !has_children {
                    empty_line(w, t)?;
                    continue;
                }
                start_line(w, t)?;
                stack.push(Frame::Close("metadata", depth));
                // Unmodelled children (e.g. `<smpte:image>`) follow the
                // modelled ones; the stack is LIFO so push them first.
                for u in m.unknown_children.iter().rev() {
                    stack.push(Frame::Unknown(u, depth + 1));
                }
                for c in m.children.iter().rev() {
                    stack.push(Frame::Node(c, depth + 1));
                }
            }
            Frame::Node(MetadataChild::TtmTitle(t), depth) => {
                serialize_ttm_text_like("ttm:title", t, w, depth, ns)?;
            }
            Frame::Node(MetadataChild::TtmDesc(t), depth) => {
                serialize_ttm_text_like("ttm:desc", t, w, depth, ns)?;
            }
            Frame::Node(MetadataChild::TtmCopyright(t), depth) => {
                serialize_ttm_text_like("ttm:copyright", t, w, depth, ns)?;
            }
            Frame::Node(MetadataChild::TtmAgent(a), depth) => {
                put_indent(w, depth)?;
                let mut t = BytesStart::new("ttm:agent");
                serialize_opt_attr(&mut t, "type", &a.type_)?;
                serialize_opt_attr(&mut t, "xml:id", &a.xml_id)?;
                serialize_opt_attr(&mut t, "xml:lang", &a.xml_lang)?;
                serialize_xml_space(&mut t, &a.xml_space)?;
                serialize_xml_base(&mut t, &a.xml_base)?;
                serialize_opt_attr(&mut t, "condition", &a.condition)?;
                serialize_ns_attrs(&mut t, &a.foreign_attributes, ns)?;
                let scoped = a.scoped_namespaces.clone().unwrap_or_default();
                register_scoped(ns, &scoped);
                start_line(w, t)?;
                for name in &a.names {
                    serialize_ttm_name(name, w, depth + 1, ns)?;
                }
                for u in &a.unknown_children {
                    serialize_unknown_element(u, w, depth + 1, ns)?;
                }
                end_line(w, depth, "ttm:agent")?;
            }
            Frame::Node(MetadataChild::TtmName(n), depth) => {
                serialize_ttm_name(n, w, depth, ns)?;
            }
            Frame::Node(MetadataChild::TtmItem(item), depth) => {
                serialize_ttm_item(item, w, depth, ns)?;
            }
            Frame::Node(MetadataChild::EbuttmDocumentMetadata(eb), depth) => {
                put_indent(w, depth)?;
                let mut t = BytesStart::new("ebuttm:documentMetadata");
                serialize_ns_attrs(&mut t, &eb.foreign_attributes, ns)?;
                let scoped = eb.scoped_namespaces.clone().unwrap_or_default();
                register_scoped(ns, &scoped);
                start_line(w, t)?;
                stack.push(Frame::Close("ebuttm:documentMetadata", depth));
                for u in eb.unknown_children.iter().rev() {
                    stack.push(Frame::Unknown(u, depth + 1));
                }
                for c in eb.children.iter().rev() {
                    stack.push(Frame::Node(c, depth + 1));
                }
            }
            Frame::Node(MetadataChild::EbuttmConformsToStandard(cs), depth) => {
                put_indent(w, depth)?;
                let mut t = BytesStart::new("ebuttm:conformsToStandard");
                serialize_ns_attrs(&mut t, &cs.foreign_attributes, ns)?;
                let scoped = cs.scoped_namespaces.clone().unwrap_or_default();
                register_scoped(ns, &scoped);
                start_inline(w, t)?;
                put_text(w, &cs.text)?;
                end_inline_line(w, "ebuttm:conformsToStandard")?;
            }
            Frame::Node(MetadataChild::IttmAltText(alt), depth) => {
                put_indent(w, depth)?;
                let mut t = BytesStart::new("ittm:altText");
                serialize_opt_attr(&mut t, "xml:id", &alt.xml_id)?;
                serialize_opt_attr(&mut t, "xml:lang", &alt.xml_lang)?;
                serialize_xml_space(&mut t, &alt.xml_space)?;
                serialize_xml_base(&mut t, &alt.xml_base)?;
                serialize_ns_attrs(&mut t, &alt.foreign_attributes, ns)?;
                let scoped = alt.scoped_namespaces.clone().unwrap_or_default();
                register_scoped(ns, &scoped);
                write_text_body(w, t, &alt.text, &alt.unknown_children, "ittm:altText", ns)?;
            }
            Frame::Node(MetadataChild::Unknown(u), depth) => {
                serialize_unknown_element(u, w, depth, ns)?;
            }
            Frame::Unknown(u, depth) => {
                serialize_unknown_element(u, w, depth, ns)?;
            }
            Frame::Close(tag, depth) => {
                end_line(w, depth, tag)?;
            }
        }
    }
    Ok(())
}

/// Write `<tag ...>text[unknown children]</tag>` on one line. Unmodelled child
/// elements follow the text with no layout whitespace (character data is
/// significant here), so nothing preserved at parse is dropped on write.
fn write_text_body(
    w: &mut W,
    t: BytesStart<'_>,
    text: &str,
    unknown_children: &[UnknownElement],
    name: &str,
    ns: &mut NamespaceMap,
) -> WriteOutcome {
    start_inline(w, t)?;
    put_text(w, text)?;
    w.compact += 1;
    for u in unknown_children {
        serialize_unknown_element(u, w, 0, ns)?;
    }
    w.compact -= 1;
    end_inline_line(w, name)
}

/// Close out a block element's opening tag `t`: `<x/>` when it has no
/// unmodelled children, else `<x>` + the children + `</x>`.
fn finish_with_unknowns(
    w: &mut W,
    t: BytesStart<'_>,
    unknown_children: &[UnknownElement],
    indent: usize,
    name: &str,
    ns: &mut NamespaceMap,
) -> WriteOutcome {
    if unknown_children.is_empty() {
        return empty_line(w, t);
    }
    start_line(w, t)?;
    for u in unknown_children {
        serialize_unknown_element(u, w, indent + 1, ns)?;
    }
    end_line(w, indent, name)
}

/// Serialize a text-only TT Metadata element (`ttm:title`/`ttm:desc`/
/// `ttm:copyright`) with its full attribute set — TTML2 §14.1.4/§14.1.5/§14.1.8.
fn serialize_ttm_text_like(
    tag: &str,
    elem: &TtmTextElement,
    w: &mut W,
    depth: usize,
    ns: &mut NamespaceMap,
) -> WriteOutcome {
    put_indent(w, depth)?;
    let mut t = BytesStart::new(tag);
    serialize_opt_attr(&mut t, "xml:id", &elem.xml_id)?;
    serialize_opt_attr(&mut t, "xml:lang", &elem.xml_lang)?;
    serialize_xml_space(&mut t, &elem.xml_space)?;
    serialize_xml_base(&mut t, &elem.xml_base)?;
    serialize_opt_attr(&mut t, "condition", &elem.condition)?;
    serialize_ns_attrs(&mut t, &elem.foreign_attributes, ns)?;
    let scoped = elem.scoped_namespaces.clone().unwrap_or_default();
    register_scoped(ns, &scoped);
    write_text_body(w, t, &elem.text, &elem.unknown_children, tag, ns)
}

/// Serialize `<ttm:name>` — TTML2 §14.1.7.
fn serialize_ttm_name(
    n: &TtmNameElement,
    w: &mut W,
    depth: usize,
    ns: &mut NamespaceMap,
) -> WriteOutcome {
    put_indent(w, depth)?;
    let mut t = BytesStart::new("ttm:name");
    serialize_opt_attr(&mut t, "type", &n.type_)?;
    serialize_opt_attr(&mut t, "xml:id", &n.xml_id)?;
    serialize_opt_attr(&mut t, "xml:lang", &n.xml_lang)?;
    serialize_xml_space(&mut t, &n.xml_space)?;
    serialize_xml_base(&mut t, &n.xml_base)?;
    serialize_opt_attr(&mut t, "condition", &n.condition)?;
    serialize_ns_attrs(&mut t, &n.foreign_attributes, ns)?;
    let scoped = n.scoped_namespaces.clone().unwrap_or_default();
    register_scoped(ns, &scoped);
    write_text_body(w, t, &n.text, &n.unknown_children, "ttm:name", ns)
}

/// Serialize `<ttm:item>` — TTML2 §14.1.6.
fn serialize_ttm_item(
    item: &TtmItemElement,
    w: &mut W,
    depth: usize,
    ns: &mut NamespaceMap,
) -> WriteOutcome {
    put_indent(w, depth)?;
    let mut t = BytesStart::new("ttm:item");
    serialize_opt_attr(&mut t, "name", &item.name)?;
    serialize_opt_attr(&mut t, "xml:id", &item.xml_id)?;
    serialize_opt_attr(&mut t, "xml:lang", &item.xml_lang)?;
    serialize_xml_space(&mut t, &item.xml_space)?;
    serialize_xml_base(&mut t, &item.xml_base)?;
    serialize_opt_attr(&mut t, "condition", &item.condition)?;
    serialize_ns_attrs(&mut t, &item.foreign_attributes, ns)?;
    let scoped = item.scoped_namespaces.clone().unwrap_or_default();
    register_scoped(ns, &scoped);

    let has_children = !item.items.is_empty() || !item.unknown_children.is_empty();
    if !has_children {
        match item.text.as_deref() {
            Some(text) if !text.is_empty() => {
                start_inline(w, t)?;
                put_text(w, text)?;
                end_inline_line(w, "ttm:item")
            }
            _ => empty_line(w, t),
        }?;
        return Ok(());
    }
    start_line(w, t)?;
    if let Some(text) = item.text.as_deref().filter(|t| !t.trim().is_empty()) {
        put_indent(w, depth + 1)?;
        put_text(w, text.trim())?;
        put_nl(w)?;
    }
    for nested in &item.items {
        serialize_ttm_item(nested, w, depth + 1, ns)?;
    }
    for u in &item.unknown_children {
        serialize_unknown_element(u, w, depth + 1, ns)?;
    }
    end_line(w, depth, "ttm:item")
}

/// Serialize `<styling>` — TTML2 §10.1.3.
fn serialize_styling_element(
    styling: &StylingElement,
    w: &mut W,
    indent: usize,
    ns: &mut NamespaceMap,
) -> WriteOutcome {
    put_indent(w, indent)?;
    let mut t = BytesStart::new("styling");
    serialize_opt_attr(&mut t, "xml:id", &styling.xml_id)?;
    serialize_opt_attr(&mut t, "xml:lang", &styling.xml_lang)?;
    serialize_xml_space(&mut t, &styling.xml_space)?;
    serialize_xml_base(&mut t, &styling.xml_base)?;
    serialize_ns_attrs(&mut t, &styling.foreign_attributes, ns)?;
    start_line(w, t)?;
    for init in &styling.initials {
        put_indent(w, indent + 1)?;
        let mut t = BytesStart::new("initial");
        serialize_opt_attr(&mut t, "xml:id", &init.xml_id)?;
        serialize_opt_attr(&mut t, "xml:lang", &init.xml_lang)?;
        serialize_xml_space(&mut t, &init.xml_space)?;
        serialize_xml_base(&mut t, &init.xml_base)?;
        serialize_opt_attr(&mut t, "condition", &init.condition)?;
        serialize_style_attrs(&init.style_attributes, &mut t)?;
        serialize_ns_attrs(&mut t, &init.foreign_attributes, ns)?;
        finish_with_unknowns(w, t, &init.unknown_children, indent + 1, "initial", ns)?;
    }
    for style in &styling.styles {
        put_indent(w, indent + 1)?;
        let mut t = BytesStart::new("style");
        serialize_opt_attr(&mut t, "xml:id", &style.xml_id)?;
        serialize_opt_attr(&mut t, "xml:lang", &style.xml_lang)?;
        serialize_xml_space(&mut t, &style.xml_space)?;
        serialize_xml_base(&mut t, &style.xml_base)?;
        serialize_opt_attr(&mut t, "condition", &style.condition)?;
        serialize_opt_attr(&mut t, "style", &style.style)?;
        serialize_style_attrs(&style.style_attributes, &mut t)?;
        serialize_ns_attrs(&mut t, &style.foreign_attributes, ns)?;
        finish_with_unknowns(w, t, &style.unknown_children, indent + 1, "style", ns)?;
    }
    for unknown in &styling.unknown_children {
        serialize_unknown_element(unknown, w, indent + 1, ns)?;
    }
    end_line(w, indent, "styling")
}

/// Serialize `<layout>` — TTML2 §11.1.1.
fn serialize_layout_element(
    layout: &LayoutElement,
    w: &mut W,
    indent: usize,
    ns: &mut NamespaceMap,
) -> WriteOutcome {
    put_indent(w, indent)?;
    let mut t = BytesStart::new("layout");
    serialize_opt_attr(&mut t, "xml:id", &layout.xml_id)?;
    serialize_opt_attr(&mut t, "xml:lang", &layout.xml_lang)?;
    serialize_xml_space(&mut t, &layout.xml_space)?;
    serialize_xml_base(&mut t, &layout.xml_base)?;
    serialize_ns_attrs(&mut t, &layout.foreign_attributes, ns)?;
    start_line(w, t)?;
    for region in &layout.regions {
        serialize_region_element(region, w, indent + 1, ns)?;
    }
    for unknown in &layout.unknown_children {
        serialize_unknown_element(unknown, w, indent + 1, ns)?;
    }
    end_line(w, indent, "layout")
}

/// Serialize `<region>` — TTML2 §11.1.2.
fn serialize_region_element(
    region: &RegionElement,
    w: &mut W,
    indent: usize,
    ns: &mut NamespaceMap,
) -> WriteOutcome {
    put_indent(w, indent)?;
    let mut t = BytesStart::new("region");
    serialize_common_timing_attrs(
        &mut t,
        region.begin.as_deref(),
        region.dur.as_deref(),
        region.end.as_deref(),
        region.time_container.as_deref(),
    )?;
    serialize_opt_attr(&mut t, "style", &region.style)?;
    serialize_opt_attr(&mut t, "animate", &region.animate)?;
    serialize_opt_attr(&mut t, "condition", &region.condition)?;
    serialize_opt_attr(&mut t, "ttm:role", &region.ttm_role)?;
    serialize_opt_attr(&mut t, "ttm:roleSource", &region.ttm_role_source)?;
    serialize_style_attrs(&region.style_attributes, &mut t)?;
    serialize_opt_attr(&mut t, "xml:id", &region.xml_id)?;
    serialize_opt_attr(&mut t, "xml:lang", &region.xml_lang)?;
    serialize_xml_space(&mut t, &region.xml_space)?;
    serialize_xml_base(&mut t, &region.xml_base)?;
    serialize_ns_attrs(&mut t, &region.foreign_attributes, ns)?;

    let has_children = !region.metadata.is_empty()
        || !region.animations.is_empty()
        || !region.styles.is_empty()
        || !region.unknown_children.is_empty();
    if !has_children {
        empty_line(w, t)?;
        return Ok(());
    }
    start_line(w, t)?;
    for meta in &region.metadata {
        serialize_metadata_child(meta, w, indent + 1, ns)?;
    }
    for anim in &region.animations {
        serialize_animation_child(anim, w, indent + 1, ns)?;
    }
    for style in &region.styles {
        put_indent(w, indent + 1)?;
        let mut t = BytesStart::new("style");
        serialize_opt_attr(&mut t, "xml:id", &style.xml_id)?;
        serialize_opt_attr(&mut t, "xml:lang", &style.xml_lang)?;
        serialize_xml_space(&mut t, &style.xml_space)?;
        serialize_xml_base(&mut t, &style.xml_base)?;
        serialize_opt_attr(&mut t, "condition", &style.condition)?;
        serialize_opt_attr(&mut t, "style", &style.style)?;
        serialize_style_attrs(&style.style_attributes, &mut t)?;
        serialize_ns_attrs(&mut t, &style.foreign_attributes, ns)?;
        empty_line(w, t)?;
    }
    for unknown in &region.unknown_children {
        serialize_unknown_element(unknown, w, indent + 1, ns)?;
    }
    end_line(w, indent, "region")
}

/// Serialize an animation child — TTML2 §13.1.3.
fn serialize_animation_child(
    anim: &AnimationChild,
    w: &mut W,
    indent: usize,
    ns: &mut NamespaceMap,
) -> WriteOutcome {
    match anim {
        AnimationChild::Set(set) => {
            put_indent(w, indent)?;
            let mut t = BytesStart::new("set");
            serialize_common_timing_attrs(
                &mut t,
                set.begin.as_deref(),
                set.dur.as_deref(),
                set.end.as_deref(),
                None,
            )?;
            serialize_opt_attr(&mut t, "fill", &set.fill)?;
            serialize_opt_attr(&mut t, "repeatCount", &set.repeat_count)?;
            serialize_opt_attr(&mut t, "condition", &set.condition)?;
            serialize_opt_attr(&mut t, "ttm:role", &set.ttm_role)?;
            serialize_opt_attr(&mut t, "ttm:roleSource", &set.ttm_role_source)?;
            serialize_style_attrs(&set.style_attributes, &mut t)?;
            serialize_opt_attr(&mut t, "xml:id", &set.xml_id)?;
            serialize_opt_attr(&mut t, "xml:lang", &set.xml_lang)?;
            serialize_xml_space(&mut t, &set.xml_space)?;
            serialize_xml_base(&mut t, &set.xml_base)?;
            serialize_ns_attrs(&mut t, &set.foreign_attributes, ns)?;

            let has_children = !set.metadata.is_empty() || !set.unknown_children.is_empty();
            if !has_children {
                empty_line(w, t)?;
                return Ok(());
            }
            start_line(w, t)?;
            for meta in &set.metadata {
                serialize_metadata_child(meta, w, indent + 1, ns)?;
            }
            for unknown in &set.unknown_children {
                serialize_unknown_element(unknown, w, indent + 1, ns)?;
            }
            end_line(w, indent, "set")
        }
    }
}

/// Write the shared timing attributes — TTML2 §11.3.
fn serialize_common_timing_attrs(
    t: &mut BytesStart<'_>,
    begin: Option<&str>,
    dur: Option<&str>,
    end: Option<&str>,
    time_container: Option<&str>,
) -> WriteOutcome {
    if let Some(b) = begin {
        push_attr(t, "begin", b);
    }
    if let Some(d) = dur {
        push_attr(t, "dur", d);
    }
    if let Some(e) = end {
        push_attr(t, "end", e);
    }
    if let Some(tc) = time_container {
        push_attr(t, "timeContainer", tc);
    }
    Ok(())
}

/// Write an optional attribute, skipping absent and empty values.
fn serialize_opt_attr(t: &mut BytesStart<'_>, name: &str, value: &Option<String>) -> WriteOutcome {
    if let Some(v) = value
        && !v.is_empty()
    {
        push_attr(t, name, v);
    }
    Ok(())
}

/// Like `serialize_style_attrs` but skips the tts:extent attribute
/// (used when tts:extent is already output via an explicit field like on ImageElement).
fn serialize_style_attrs_skip_extent(
    attrs: &StyleAttributes,
    t: &mut BytesStart<'_>,
) -> WriteOutcome {
    serialize_opt_attr(t, "tts:backgroundColor", &attrs.tts_background_color)?;
    serialize_opt_attr(t, "tts:backgroundClip", &attrs.tts_background_clip)?;
    serialize_opt_attr(t, "tts:backgroundExtent", &attrs.tts_background_extent)?;
    serialize_opt_attr(t, "tts:backgroundImage", &attrs.tts_background_image)?;
    serialize_opt_attr(t, "tts:backgroundOrigin", &attrs.tts_background_origin)?;
    serialize_opt_attr(t, "tts:backgroundPosition", &attrs.tts_background_position)?;
    serialize_opt_attr(t, "tts:backgroundRepeat", &attrs.tts_background_repeat)?;
    serialize_opt_attr(t, "tts:border", &attrs.tts_border)?;
    serialize_opt_attr(t, "tts:bpd", &attrs.tts_bpd)?;
    serialize_opt_attr(t, "tts:color", &attrs.tts_color)?;
    serialize_opt_attr(t, "tts:direction", &attrs.tts_direction)?;
    serialize_opt_attr(t, "tts:disparity", &attrs.tts_disparity)?;
    serialize_opt_attr(t, "tts:display", &attrs.tts_display)?;
    serialize_opt_attr(t, "tts:displayAlign", &attrs.tts_display_align)?;
    serialize_opt_attr(t, "tts:fontFamily", &attrs.tts_font_family)?;
    serialize_opt_attr(t, "tts:fontKerning", &attrs.tts_font_kerning)?;
    serialize_opt_attr(
        t,
        "tts:fontSelectionStrategy",
        &attrs.tts_font_selection_strategy,
    )?;
    serialize_opt_attr(t, "tts:fontShear", &attrs.tts_font_shear)?;
    serialize_opt_attr(t, "tts:fontSize", &attrs.tts_font_size)?;
    serialize_opt_attr(t, "tts:fontStyle", &attrs.tts_font_style)?;
    serialize_opt_attr(t, "tts:fontVariant", &attrs.tts_font_variant)?;
    serialize_opt_attr(t, "tts:fontWeight", &attrs.tts_font_weight)?;
    serialize_opt_attr(t, "tts:ipd", &attrs.tts_ipd)?;
    serialize_opt_attr(t, "tts:letterSpacing", &attrs.tts_letter_spacing)?;
    serialize_opt_attr(t, "tts:lineHeight", &attrs.tts_line_height)?;
    serialize_opt_attr(t, "tts:lineShear", &attrs.tts_line_shear)?;
    serialize_opt_attr(t, "tts:luminanceGain", &attrs.tts_luminance_gain)?;
    serialize_opt_attr(t, "tts:opacity", &attrs.tts_opacity)?;
    serialize_opt_attr(t, "tts:origin", &attrs.tts_origin)?;
    serialize_opt_attr(t, "tts:overflow", &attrs.tts_overflow)?;
    serialize_opt_attr(t, "tts:padding", &attrs.tts_padding)?;
    serialize_opt_attr(t, "tts:position", &attrs.tts_position)?;
    serialize_opt_attr(t, "tts:ruby", &attrs.tts_ruby)?;
    serialize_opt_attr(t, "tts:rubyAlign", &attrs.tts_ruby_align)?;
    serialize_opt_attr(t, "tts:rubyPosition", &attrs.tts_ruby_position)?;
    serialize_opt_attr(t, "tts:rubyReserve", &attrs.tts_ruby_reserve)?;
    serialize_opt_attr(t, "tts:shear", &attrs.tts_shear)?;
    serialize_opt_attr(t, "tts:showBackground", &attrs.tts_show_background)?;
    serialize_opt_attr(t, "tts:textAlign", &attrs.tts_text_align)?;
    serialize_opt_attr(t, "tts:textCombine", &attrs.tts_text_combine)?;
    serialize_opt_attr(t, "tts:textDecoration", &attrs.tts_text_decoration)?;
    serialize_opt_attr(t, "tts:textEmphasis", &attrs.tts_text_emphasis)?;
    serialize_opt_attr(t, "tts:textOrientation", &attrs.tts_text_orientation)?;
    serialize_opt_attr(t, "tts:textOutline", &attrs.tts_text_outline)?;
    serialize_opt_attr(t, "tts:textShadow", &attrs.tts_text_shadow)?;
    serialize_opt_attr(t, "tts:unicodeBidi", &attrs.tts_unicode_bidi)?;
    serialize_opt_attr(t, "tts:visibility", &attrs.tts_visibility)?;
    serialize_opt_attr(t, "tts:wrapOption", &attrs.tts_wrap_option)?;
    serialize_opt_attr(t, "tts:writingMode", &attrs.tts_writing_mode)?;
    serialize_opt_attr(t, "tts:zIndex", &attrs.tts_z_index)?;
    serialize_opt_attr(t, "tta:gain", &attrs.tta_gain)?;
    serialize_opt_attr(t, "tta:pan", &attrs.tta_pan)?;
    serialize_opt_attr(t, "tta:pitch", &attrs.tta_pitch)?;
    serialize_opt_attr(t, "tta:speak", &attrs.tta_speak)?;
    serialize_opt_attr(t, "itts:forcedDisplay", &attrs.itts_forced_display)?;
    serialize_opt_attr(t, "itts:fillLineGap", &attrs.itts_fill_line_gap)?;
    serialize_opt_attr(t, "ebutts:linePadding", &attrs.ebutts_line_padding)?;
    serialize_opt_attr(t, "ebutts:multiRowAlign", &attrs.ebutts_multi_row_align)
}

fn serialize_style_attrs(attrs: &StyleAttributes, t: &mut BytesStart<'_>) -> WriteOutcome {
    serialize_opt_attr(t, "tts:backgroundColor", &attrs.tts_background_color)?;
    serialize_opt_attr(t, "tts:backgroundClip", &attrs.tts_background_clip)?;
    serialize_opt_attr(t, "tts:backgroundExtent", &attrs.tts_background_extent)?;
    serialize_opt_attr(t, "tts:backgroundImage", &attrs.tts_background_image)?;
    serialize_opt_attr(t, "tts:backgroundOrigin", &attrs.tts_background_origin)?;
    serialize_opt_attr(t, "tts:backgroundPosition", &attrs.tts_background_position)?;
    serialize_opt_attr(t, "tts:backgroundRepeat", &attrs.tts_background_repeat)?;
    serialize_opt_attr(t, "tts:border", &attrs.tts_border)?;
    serialize_opt_attr(t, "tts:bpd", &attrs.tts_bpd)?;
    serialize_opt_attr(t, "tts:color", &attrs.tts_color)?;
    serialize_opt_attr(t, "tts:direction", &attrs.tts_direction)?;
    serialize_opt_attr(t, "tts:disparity", &attrs.tts_disparity)?;
    serialize_opt_attr(t, "tts:display", &attrs.tts_display)?;
    serialize_opt_attr(t, "tts:displayAlign", &attrs.tts_display_align)?;
    serialize_opt_attr(t, "tts:extent", &attrs.tts_extent)?;
    serialize_opt_attr(t, "tts:fontFamily", &attrs.tts_font_family)?;
    serialize_opt_attr(t, "tts:fontKerning", &attrs.tts_font_kerning)?;
    serialize_opt_attr(
        t,
        "tts:fontSelectionStrategy",
        &attrs.tts_font_selection_strategy,
    )?;
    serialize_opt_attr(t, "tts:fontShear", &attrs.tts_font_shear)?;
    serialize_opt_attr(t, "tts:fontSize", &attrs.tts_font_size)?;
    serialize_opt_attr(t, "tts:fontStyle", &attrs.tts_font_style)?;
    serialize_opt_attr(t, "tts:fontVariant", &attrs.tts_font_variant)?;
    serialize_opt_attr(t, "tts:fontWeight", &attrs.tts_font_weight)?;
    serialize_opt_attr(t, "tts:ipd", &attrs.tts_ipd)?;
    serialize_opt_attr(t, "tts:letterSpacing", &attrs.tts_letter_spacing)?;
    serialize_opt_attr(t, "tts:lineHeight", &attrs.tts_line_height)?;
    serialize_opt_attr(t, "tts:lineShear", &attrs.tts_line_shear)?;
    serialize_opt_attr(t, "tts:luminanceGain", &attrs.tts_luminance_gain)?;
    serialize_opt_attr(t, "tts:opacity", &attrs.tts_opacity)?;
    serialize_opt_attr(t, "tts:origin", &attrs.tts_origin)?;
    serialize_opt_attr(t, "tts:overflow", &attrs.tts_overflow)?;
    serialize_opt_attr(t, "tts:padding", &attrs.tts_padding)?;
    serialize_opt_attr(t, "tts:position", &attrs.tts_position)?;
    serialize_opt_attr(t, "tts:ruby", &attrs.tts_ruby)?;
    serialize_opt_attr(t, "tts:rubyAlign", &attrs.tts_ruby_align)?;
    serialize_opt_attr(t, "tts:rubyPosition", &attrs.tts_ruby_position)?;
    serialize_opt_attr(t, "tts:rubyReserve", &attrs.tts_ruby_reserve)?;
    serialize_opt_attr(t, "tts:shear", &attrs.tts_shear)?;
    serialize_opt_attr(t, "tts:showBackground", &attrs.tts_show_background)?;
    serialize_opt_attr(t, "tts:textAlign", &attrs.tts_text_align)?;
    serialize_opt_attr(t, "tts:textCombine", &attrs.tts_text_combine)?;
    serialize_opt_attr(t, "tts:textDecoration", &attrs.tts_text_decoration)?;
    serialize_opt_attr(t, "tts:textEmphasis", &attrs.tts_text_emphasis)?;
    serialize_opt_attr(t, "tts:textOrientation", &attrs.tts_text_orientation)?;
    serialize_opt_attr(t, "tts:textOutline", &attrs.tts_text_outline)?;
    serialize_opt_attr(t, "tts:textShadow", &attrs.tts_text_shadow)?;
    serialize_opt_attr(t, "tts:unicodeBidi", &attrs.tts_unicode_bidi)?;
    serialize_opt_attr(t, "tts:visibility", &attrs.tts_visibility)?;
    serialize_opt_attr(t, "tts:wrapOption", &attrs.tts_wrap_option)?;
    serialize_opt_attr(t, "tts:writingMode", &attrs.tts_writing_mode)?;
    serialize_opt_attr(t, "tts:zIndex", &attrs.tts_z_index)?;
    serialize_opt_attr(t, "tta:gain", &attrs.tta_gain)?;
    serialize_opt_attr(t, "tta:pan", &attrs.tta_pan)?;
    serialize_opt_attr(t, "tta:pitch", &attrs.tta_pitch)?;
    serialize_opt_attr(t, "tta:speak", &attrs.tta_speak)?;
    serialize_opt_attr(t, "itts:forcedDisplay", &attrs.itts_forced_display)?;
    serialize_opt_attr(t, "itts:fillLineGap", &attrs.itts_fill_line_gap)?;
    serialize_opt_attr(t, "ebutts:linePadding", &attrs.ebutts_line_padding)?;
    serialize_opt_attr(t, "ebutts:multiRowAlign", &attrs.ebutts_multi_row_align)
}

pub(super) fn parse_style_attributes(node: &StartTag) -> StyleAttributes {
    StyleAttributes {
        tts_background_color: attribute_value(node, NS_TTS, "backgroundColor")
            .map(|s| s.to_string()),
        tts_background_clip: attribute_value(node, NS_TTS, "backgroundClip").map(|s| s.to_string()),
        tts_background_extent: attribute_value(node, NS_TTS, "backgroundExtent")
            .map(|s| s.to_string()),
        tts_background_image: attribute_value(node, NS_TTS, "backgroundImage")
            .map(|s| s.to_string()),
        tts_background_origin: attribute_value(node, NS_TTS, "backgroundOrigin")
            .map(|s| s.to_string()),
        tts_background_position: attribute_value(node, NS_TTS, "backgroundPosition")
            .map(|s| s.to_string()),
        tts_background_repeat: attribute_value(node, NS_TTS, "backgroundRepeat")
            .map(|s| s.to_string()),
        tts_border: attribute_value(node, NS_TTS, "border").map(|s| s.to_string()),
        tts_bpd: attribute_value(node, NS_TTS, "bpd").map(|s| s.to_string()),
        tts_color: attribute_value(node, NS_TTS, "color").map(|s| s.to_string()),
        tts_direction: attribute_value(node, NS_TTS, "direction").map(|s| s.to_string()),
        tts_disparity: attribute_value(node, NS_TTS, "disparity").map(|s| s.to_string()),
        tts_display: attribute_value(node, NS_TTS, "display").map(|s| s.to_string()),
        tts_display_align: attribute_value(node, NS_TTS, "displayAlign").map(|s| s.to_string()),
        tts_extent: attribute_value(node, NS_TTS, "extent").map(|s| s.to_string()),
        tts_font_family: attribute_value(node, NS_TTS, "fontFamily").map(|s| s.to_string()),
        tts_font_kerning: attribute_value(node, NS_TTS, "fontKerning").map(|s| s.to_string()),
        tts_font_selection_strategy: attribute_value(node, NS_TTS, "fontSelectionStrategy")
            .map(|s| s.to_string()),
        tts_font_shear: attribute_value(node, NS_TTS, "fontShear").map(|s| s.to_string()),
        tts_font_size: attribute_value(node, NS_TTS, "fontSize").map(|s| s.to_string()),
        tts_font_style: attribute_value(node, NS_TTS, "fontStyle").map(|s| s.to_string()),
        tts_font_variant: attribute_value(node, NS_TTS, "fontVariant").map(|s| s.to_string()),
        tts_font_weight: attribute_value(node, NS_TTS, "fontWeight").map(|s| s.to_string()),
        tts_ipd: attribute_value(node, NS_TTS, "ipd").map(|s| s.to_string()),
        tts_letter_spacing: attribute_value(node, NS_TTS, "letterSpacing").map(|s| s.to_string()),
        tts_line_height: attribute_value(node, NS_TTS, "lineHeight").map(|s| s.to_string()),
        tts_line_shear: attribute_value(node, NS_TTS, "lineShear").map(|s| s.to_string()),
        tts_luminance_gain: attribute_value(node, NS_TTS, "luminanceGain").map(|s| s.to_string()),
        tts_opacity: attribute_value(node, NS_TTS, "opacity").map(|s| s.to_string()),
        tts_origin: attribute_value(node, NS_TTS, "origin").map(|s| s.to_string()),
        tts_overflow: attribute_value(node, NS_TTS, "overflow").map(|s| s.to_string()),
        tts_padding: attribute_value(node, NS_TTS, "padding").map(|s| s.to_string()),
        tts_position: attribute_value(node, NS_TTS, "position").map(|s| s.to_string()),
        tts_ruby: attribute_value(node, NS_TTS, "ruby").map(|s| s.to_string()),
        tts_ruby_align: attribute_value(node, NS_TTS, "rubyAlign").map(|s| s.to_string()),
        tts_ruby_position: attribute_value(node, NS_TTS, "rubyPosition").map(|s| s.to_string()),
        tts_ruby_reserve: attribute_value(node, NS_TTS, "rubyReserve").map(|s| s.to_string()),
        tts_shear: attribute_value(node, NS_TTS, "shear").map(|s| s.to_string()),
        tts_show_background: attribute_value(node, NS_TTS, "showBackground").map(|s| s.to_string()),
        tts_text_align: attribute_value(node, NS_TTS, "textAlign").map(|s| s.to_string()),
        tts_text_combine: attribute_value(node, NS_TTS, "textCombine").map(|s| s.to_string()),
        tts_text_decoration: attribute_value(node, NS_TTS, "textDecoration").map(|s| s.to_string()),
        tts_text_emphasis: attribute_value(node, NS_TTS, "textEmphasis").map(|s| s.to_string()),
        tts_text_orientation: attribute_value(node, NS_TTS, "textOrientation")
            .map(|s| s.to_string()),
        tts_text_outline: attribute_value(node, NS_TTS, "textOutline").map(|s| s.to_string()),
        tts_text_shadow: attribute_value(node, NS_TTS, "textShadow").map(|s| s.to_string()),
        tts_unicode_bidi: attribute_value(node, NS_TTS, "unicodeBidi").map(|s| s.to_string()),
        tts_visibility: attribute_value(node, NS_TTS, "visibility").map(|s| s.to_string()),
        tts_wrap_option: attribute_value(node, NS_TTS, "wrapOption").map(|s| s.to_string()),
        tts_writing_mode: attribute_value(node, NS_TTS, "writingMode").map(|s| s.to_string()),
        tts_z_index: attribute_value(node, NS_TTS, "zIndex").map(|s| s.to_string()),
        tta_gain: attribute_value(node, NS_TTA, "gain").map(|s| s.to_string()),
        tta_pan: attribute_value(node, NS_TTA, "pan").map(|s| s.to_string()),
        tta_pitch: attribute_value(node, NS_TTA, "pitch").map(|s| s.to_string()),
        tta_speak: attribute_value(node, NS_TTA, "speak").map(|s| s.to_string()),
        itts_forced_display: attribute_value(node, NS_ITTS, "forcedDisplay").map(|s| s.to_string()),
        itts_fill_line_gap: attribute_value(node, NS_ITTS, "fillLineGap").map(|s| s.to_string()),
        ebutts_line_padding: attribute_value(node, NS_EBUTTS, "linePadding").map(|s| s.to_string()),
        ebutts_multi_row_align: attribute_value(node, NS_EBUTTS, "multiRowAlign")
            .map(|s| s.to_string()),
    }
}
