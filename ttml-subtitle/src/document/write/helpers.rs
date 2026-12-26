use super::super::*;

use super::namespaces::*;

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

/// Note every preserved attribute's name and the declarations in its scope.
pub(super) fn push_attrs<'a>(ns: &mut NamespacePlan<'a>, attrs: &'a [ForeignAttribute]) {
    for attr in attrs {
        ns.name(attr.prefix.as_deref(), attr.namespace.as_deref());
        ns.scope(&attr.scoped_namespaces);
    }
}

/// Register the well-known namespaces a [`StyleAttributes`] value references
/// (a style attribute in namespace X requires `xmlns:` for X on `<tt>`).
pub(super) fn style_attrs_namespaces(attrs: &StyleAttributes, ns: &mut NamespacePlan<'_>) {
    if style_attrs_use_ns(attrs, NS_TTA) {
        ns.model(NS_TTA);
    }
    if style_attrs_use_ns(attrs, NS_ITTS) {
        ns.model(NS_ITTS);
    }
    if style_attrs_use_ns(attrs, NS_EBUTTS) {
        ns.model(NS_EBUTTS);
    }
}

/// Does any field of `attrs` belong to namespace `ns`? The per-URI check the
/// pre-#1110 `*_ns_needed` helpers each inlined, kept as one function.
pub(crate) fn style_attrs_use_ns(attrs: &StyleAttributes, ns: &str) -> bool {
    let fields: &[(&str, &Option<String>)] = &[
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

/// Push the inline children of a `<p>`/`<span>` onto the walk stack.
pub(super) fn push_inlines<'a>(
    ns: &mut NamespacePlan<'a>,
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
