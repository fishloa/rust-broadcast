use super::super::*;

use super::namespaces::*;

/// After a mid-document `xmlns:` override wins at `<tt>` scope (see the
/// self-heal pass in [`collect_namespaces`]), re-associate every preserved
/// item that *resolved* to the overridden URI through this prefix: an item
/// whose recorded prefix is `prefix` but whose captured URI differs from
/// the winner sat in the scope of the override, so re-pointing it keeps the
/// re-parsed namespaces exactly as they resolved before. Iterative: span
/// and unknown chains built via the struct API are unbounded (#1110/TT-W1).

pub(crate) fn heal_last_wins(tt: &mut TtElement, prefix: &str, uri: &str) {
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
pub(crate) enum WalkNode<'a> {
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
pub(crate) fn push_attrs(ns: &mut NamespaceMap, attrs: &[ForeignAttribute]) {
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
pub(crate) fn style_attrs_namespaces(attrs: &StyleAttributes, ns: &mut NamespaceMap) {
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
pub(crate) fn style_attrs_use_ns(attrs: &StyleAttributes, ns: &str) -> bool {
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
pub(crate) fn register_scoped(ns: &mut NamespaceMap, scoped: &[(String, String)]) {
    for (prefix, uri) in scoped {
        ns.add_scoped(prefix, uri);
    }
}

/// Push the inline children of a `<p>`/`<span>` onto the walk stack.
pub(crate) fn push_inlines<'a>(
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
