use super::*;

// ─── XML Parsing Helpers ───────────────────────────────────────────

// Removed: resolve_ns unused, has_itts unused

/// Get the prefixed name for an attribute value lookup in the document context.
pub(super) fn attribute_value<'a>(node: &'a StartTag, ns: &str, local: &str) -> Option<&'a str> {
    node.attribute_in(Some(ns), local)
}

/// Namespaces whose attributes the crate models explicitly: an attribute in
/// one of these is parsed into a named field (or, for a name the crate does
/// not model, belongs to the element's own vocabulary and is *not* foreign).
/// Everything else is captured as a [`ForeignAttribute`] (TTML2 §7.2).
const MODELED_ATTRIBUTE_NAMESPACES: &[&str] = &[
    NS_TT,
    NS_TTP,
    NS_TTS,
    NS_TTA,
    NS_TTM,
    NS_TT_PROFILE,
    NS_TT_FEATURE,
    NS_TT_EXTENSION,
    NS_TT_RESOURCE,
    NS_ITTS,
    NS_ITTP,
    NS_ITTM,
    NS_EBUTTS,
    NS_EBUTTM,
    NS_SMPTE,
    NS_XML,
    NS_XLINK,
    "", // no-namespace attributes like begin/dur/end
];

/// Capture every attribute of `node` whose namespace the crate does not
/// model, preserving the original `xmlns:` prefix that was in scope for it
/// (TTML2 §7.2, #1110/TT-W1).
fn foreign_attributes(node: &StartTag) -> Vec<ForeignAttribute> {
    // Each preserved attribute also carries the `xmlns:` declarations in
    // scope: an inner-scope override of a prefix (e.g. `xmlns:v="urn:two"`
    // written on the element itself) is otherwise unrecoverable, so the
    // serializer needs them to reproduce the namespace each attribute resolved
    // to (#1110/TT-W1).
    let scoped = capture_scoped_namespaces(node);
    node.attributes()
        .iter()
        .enumerate()
        .filter(|(idx, attr)| {
            // An attribute in a namespace the crate does not model is always
            // foreign. One in a modeled namespace (or no namespace) is foreign
            // too when no parser read it for this element: it is a name the
            // crate does not model there (a newer TTML attribute, a typo, a
            // vendor extension in `tts:`/`ttp:`/...), and is preserved instead
            // of being dropped (#1110/TT-W1). This relies on every field read
            // of an element happening before it asks for its foreign
            // attributes -- `foreign_attributes` is the last attribute-touching
            // field of every parse site (pinned by a test).
            !MODELED_ATTRIBUTE_NAMESPACES.contains(&attr.namespace.as_deref().unwrap_or(""))
                || !node.is_consumed(*idx)
        })
        .map(|(_, attr)| {
            let mut foreign = ForeignAttribute::new(
                prefix_for_uri(node, attr.namespace.as_deref()),
                attr.namespace.as_deref(),
                &attr.name,
                &attr.value,
            );
            foreign.scoped_namespaces = scoped.clone().unwrap_or_default();
            foreign
        })
        .collect()
}

/// Whether `node` carries an attribute in a namespace the crate does not model.
/// Used where a typed-vs-unknown decision is made *before* the typed builder
/// has read its own attributes, so read-tracking cannot be consulted yet.
fn has_foreign_namespace_attributes(node: &StartTag) -> bool {
    node.attributes()
        .iter()
        .any(|a| !MODELED_ATTRIBUTE_NAMESPACES.contains(&a.namespace.as_deref().unwrap_or("")))
}

/// The namespaced declarations on `node` that the crate does not already
/// re-declare on `<tt>`. the tree's `namespaces()` walks the whole scope
/// chain, so a declaration written on an ancestor would be captured again at
/// every descendant; declarations for URIs the crate always binds on `<tt>`
/// (the five core bindings) and for its conventional extension prefixes are
/// filtered out — a vendor namespace declared on `<tt>` therefore stays on
/// `<tt>` and is *not* copied onto every child element (TTML2 §7.2,
/// #1110/TT-W1). What remains is a declaration local to this element (or a
/// vendor binding from further up that only unknown content uses), which is
/// mirrored to `<tt>` on output: namespace-equivalent, since widening a
/// scope changes no resolved name.
fn capture_scoped_namespaces(node: &StartTag) -> Option<Vec<(String, String)>> {
    let decls: Vec<(String, String)> = node
        .scope()
        .iter()
        .filter(|(p, u)| {
            !p.is_empty()
                && p != "xml"
                && p != "xmlns"
                && !KEY_BINDINGS.iter().any(|(_, ku)| ku == u)
                && !KNOWN_FOREIGN_NAMESPACES.iter().any(|(_, ku)| ku == u)
        })
        .cloned()
        .collect();
    if decls.is_empty() { None } else { Some(decls) }
}

/// Find the `xmlns:` prefix bound to `uri` in scope of `node` (`None` for
/// no namespace or the default-namespace binding, which never carries an
/// attribute). the XML reader lists the default namespace first in
/// `namespaces()`; the first non-default prefix matching the URI wins.
fn prefix_for_uri<'a>(node: &'a StartTag, uri: Option<&str>) -> Option<&'a str> {
    let uri = uri?;
    node.scope()
        .iter()
        .find_map(|(prefix, bound)| (bound == uri && !prefix.is_empty()).then_some(prefix.as_str()))
}

/// Capture an unmodeled element as a lossless [`UnknownElement`] subtree:
/// original prefix, namespace URI, all attributes (each with the prefix
/// that was in scope for it), child elements and merged text, in document
/// order (TTML2 §7.2/§7.3, #1110/TT-W1).
///
/// The XML reader resolves QNames and consumes `xmlns:` declarations, so the
/// subtree is lossless in *resolved* identity (URI + local name + value)
/// and remembers the original prefix spelling via `prefix`; the
/// serializer re-declares every preserved URI on `<tt>` (original prefix
/// when still free, otherwise a generated `ttmfallbackN`), which is
/// namespace-equivalent to the original document.
fn parse_unknown_element(
    p: &mut Pull<'_>,
    node: &StartTag,
    depth: usize,
) -> Result<Box<UnknownElement>> {
    if depth >= MAX_UNKNOWN_DEPTH {
        return Err(Error::ConstraintViolation {
            constraint: "Unknown element nesting depth limit".to_string(),
            detail: "Foreign element nesting exceeds maximum depth of 64".to_string(),
        });
    }
    let scanned = scan_children(p, node, depth + 1)?;
    Ok(Box::new(unknown_from(node, scanned.children)))
}

/// What streaming over an element's content captured: every child as an
/// [`UnknownNode`] (text runs merged, comments and PIs dropped), the text of the
/// first child *if that child is character data*, and whether any child was an
/// element.
struct Scanned {
    children: Vec<UnknownNode>,
    first_text: String,
    has_element: bool,
}

/// Stream over the content of `node`, capturing child elements losslessly at
/// nesting depth `child_depth` and text runs in document order.
fn scan_children(p: &mut Pull<'_>, node: &StartTag, child_depth: usize) -> Result<Scanned> {
    let mut scanned = Scanned {
        children: Vec::new(),
        first_text: String::new(),
        has_element: false,
    };
    let mut first = true;
    loop {
        match p.next(node)? {
            Item::Start(child) => {
                scanned.has_element = true;
                scanned
                    .children
                    .push(UnknownNode::Element(parse_unknown_element(
                        p,
                        &child,
                        child_depth,
                    )?));
            }
            Item::Text(text) => {
                if first {
                    scanned.first_text = text.clone();
                }
                push_text(&mut scanned.children, text);
            }
            Item::Other => {}
            Item::End => break,
        }
        first = false;
    }
    Ok(scanned)
}

/// Append a text run to unknown-subtree `children`, merging with a preceding
/// text node (a comment splits a run into adjacent text nodes; merging keeps
/// the re-serialized subtree stable).
fn push_text(children: &mut Vec<UnknownNode>, text: String) {
    if text.is_empty() {
        return;
    }
    if let Some(UnknownNode::Text(last)) = children.last_mut() {
        last.push_str(&text);
    } else {
        children.push(UnknownNode::Text(text));
    }
}

/// The [`UnknownElement`] for `node` with already-captured `children`: the
/// original prefix, namespace URI, every attribute (each with the prefix that
/// was in scope for it) and the scoped `xmlns:` declarations.
fn unknown_from(node: &StartTag, children: Vec<UnknownNode>) -> UnknownElement {
    let attributes: Vec<ForeignAttribute> = node
        .attributes()
        .iter()
        .map(|attr| {
            ForeignAttribute::new(
                prefix_for_uri(node, attr.namespace.as_deref()),
                attr.namespace.as_deref(),
                &attr.name,
                &attr.value,
            )
        })
        .collect();
    // The reader resolves element names to (uri, local); recover the first
    // non-default prefix bound to the element's namespace in scope,
    // innermost-first, which is the prefix the author must have written for a
    // foreign element (a local `xmlns:v` override beats an ancestor's binding).
    //
    // Exact: the prefix the element name was written with, `None` when it was
    // unprefixed (default namespace). Guessing it from the scope gave an
    // unprefixed `<chunk/>` the `tt` prefix that `to_xml` declares, so a
    // re-parse of the output differed from the original tree.
    let prefix = node.prefix().map(String::from);
    UnknownElement {
        prefix,
        namespace: node.namespace().map(String::from),
        local_name: String::from(node.local()),
        attributes,
        children,
        scoped_namespaces: capture_scoped_namespaces(node),
    }
}

// ─── XML Parsing Functions ─────────────────────────────────────────

/// Parse the document from its root start tag: the root itself when it is
/// `<tt>`, otherwise the first `<tt>` child of a wrapper root.
pub(super) fn parse_document_root(p: &mut Pull<'_>, root: &StartTag) -> Result<TtElement> {
    if root.local() == "tt" {
        return parse_tt_root(p, root);
    }
    let mut tt = None;
    while let Some(child) = p.next_element(root)? {
        if tt.is_none() && child.local() == "tt" {
            tt = Some(parse_tt_root(p, &child)?);
        } else {
            p.skip(&child)?;
        }
    }
    tt.ok_or_else(|| Error::NotTtmlRoot(root.local().to_string()))
}

/// Check the `<tt>` namespace, then parse it.
fn parse_tt_root(p: &mut Pull<'_>, tt: &StartTag) -> Result<TtElement> {
    let tt_ns = tt.namespace();
    if tt_ns != Some(NS_TT) {
        return Err(Error::NotTtmlRoot(format!(
            "namespace {:?}",
            tt_ns.unwrap_or("(none)")
        )));
    }
    parse_tt_element(p, tt)
}

/// Parse the root `<tt>` element from an XML tree node.
fn parse_tt_element(p: &mut Pull<'_>, node: &StartTag) -> Result<TtElement> {
    let mut head = None;
    let mut body = None;
    let mut unknown_children = Vec::new();

    while let Some(child) = p.next_element(node)? {
        let name = child.local();
        let ns = child.namespace();

        match (name, ns) {
            ("head", Some(NS_TT)) => {
                head = Some(parse_head_element(p, &child)?);
            }
            ("body", Some(NS_TT)) => {
                body = Some(parse_body_element(p, &child)?);
            }
            // Foreign/unrecognized elements are kept losslessly (§7.2/§7.3).
            _ => {
                unknown_children.push(*parse_unknown_element(p, &child, 0)?);
            }
        }
    }

    Ok(TtElement {
        xml_lang: attribute_value(node, NS_XML, "lang").map(|s| s.to_string()),
        xml_id: attribute_value(node, NS_XML, "id").map(|s| s.to_string()),
        xml_space: parse_xml_space(attribute_value(node, NS_XML, "space")),
        xml_base: attribute_value(node, NS_XML, "base").map(|s| s.to_string()),
        ttp_time_base: attribute_value(node, NS_TTP, "timeBase").map(|s| s.to_string()),
        ttp_frame_rate: attribute_value(node, NS_TTP, "frameRate").map(|s| s.to_string()),
        ttp_frame_rate_multiplier: attribute_value(node, NS_TTP, "frameRateMultiplier")
            .map(|s| s.to_string()),
        ttp_tick_rate: attribute_value(node, NS_TTP, "tickRate").map(|s| s.to_string()),
        ttp_sub_frame_rate: attribute_value(node, NS_TTP, "subFrameRate").map(|s| s.to_string()),
        ttp_drop_mode: attribute_value(node, NS_TTP, "dropMode").map(|s| s.to_string()),
        ttp_marker_mode: attribute_value(node, NS_TTP, "markerMode").map(|s| s.to_string()),
        ttp_clock_mode: attribute_value(node, NS_TTP, "clockMode").map(|s| s.to_string()),
        ttp_cell_resolution: attribute_value(node, NS_TTP, "cellResolution").map(|s| s.to_string()),
        ttp_pixel_aspect_ratio: attribute_value(node, NS_TTP, "pixelAspectRatio")
            .map(|s| s.to_string()),
        ttp_display_aspect_ratio: attribute_value(node, NS_TTP, "displayAspectRatio")
            .map(|s| s.to_string()),
        ttp_profile: attribute_value(node, NS_TTP, "profile").map(|s| s.to_string()),
        ttp_content_profiles: attribute_value(node, NS_TTP, "contentProfiles")
            .map(|s| s.to_string()),
        ttp_content_profile_combination: attribute_value(node, NS_TTP, "contentProfileCombination")
            .map(|s| s.to_string()),
        ttp_processor_profiles: attribute_value(node, NS_TTP, "processorProfiles")
            .map(|s| s.to_string()),
        ttp_processor_profile_combination: attribute_value(
            node,
            NS_TTP,
            "processorProfileCombination",
        )
        .map(|s| s.to_string()),
        ttp_infer_processor_profile_method: attribute_value(
            node,
            NS_TTP,
            "inferProcessorProfileMethod",
        )
        .map(|s| s.to_string()),
        ttp_infer_processor_profile_source: attribute_value(
            node,
            NS_TTP,
            "inferProcessorProfileSource",
        )
        .map(|s| s.to_string()),
        ttp_permit_feature_narrowing: attribute_value(node, NS_TTP, "permitFeatureNarrowing")
            .map(|s| s.to_string()),
        ttp_permit_feature_widening: attribute_value(node, NS_TTP, "permitFeatureWidening")
            .map(|s| s.to_string()),
        ttp_validation: attribute_value(node, NS_TTP, "validation").map(|s| s.to_string()),
        ttp_validation_action: attribute_value(node, NS_TTP, "validationAction")
            .map(|s| s.to_string()),
        tts_extent: attribute_value(node, NS_TTS, "extent").map(|s| s.to_string()),
        ittp_active_area: attribute_value(node, NS_ITTP, "activeArea").map(|s| s.to_string()),
        ittp_aspect_ratio: attribute_value(node, NS_ITTP, "aspectRatio").map(|s| s.to_string()),
        ittp_progressively_decodable: attribute_value(node, NS_ITTP, "progressivelyDecodable")
            .map(|s| s.to_string()),
        foreign_attributes: foreign_attributes(node),
        head,
        body,
        unknown_children,
        scoped_namespaces: capture_scoped_namespaces(node),
    })
}

fn parse_head_element(p: &mut Pull<'_>, node: &StartTag) -> Result<HeadElement> {
    let mut metadata = Vec::new();
    let mut styling = None;
    let mut layout = None;
    let mut resources = None;
    let mut unknown_children = Vec::new();

    // Also collect metadata from top-level
    while let Some(child) = p.next_element(node)? {
        let name = child.local();
        let ns = child.namespace();

        match (name, ns) {
            ("metadata", Some(NS_TT)) => {
                metadata.push(MetadataChild::Metadata(*parse_metadata_element(p, &child)?));
            }
            ("title", Some(NS_TTM)) => {
                metadata.push(MetadataChild::TtmTitle(parse_ttm_text(p, &child)?));
            }
            ("desc", Some(NS_TTM)) => {
                metadata.push(MetadataChild::TtmDesc(parse_ttm_text(p, &child)?));
            }
            ("copyright", Some(NS_TTM)) => {
                metadata.push(MetadataChild::TtmCopyright(parse_ttm_text(p, &child)?));
            }
            ("agent", Some(NS_TTM)) => {
                metadata.push(MetadataChild::TtmAgent(parse_ttm_agent(p, &child)?));
            }
            ("item", Some(NS_TTM)) => {
                metadata.push(MetadataChild::TtmItem(parse_ttm_item(p, &child)?));
            }
            ("name", Some(NS_TTM)) => {
                metadata.push(MetadataChild::TtmName(parse_ttm_name(p, &child)?));
            }
            ("documentMetadata", Some(NS_EBUTTM)) => {
                metadata.push(MetadataChild::EbuttmDocumentMetadata(parse_ebuttm_element(
                    p, &child,
                )?));
            }
            ("conformsToStandard", Some(NS_EBUTTM)) => {
                metadata.push(MetadataChild::EbuttmConformsToStandard(parse_ebuttm_text(
                    p, &child,
                )?));
            }
            ("altText", Some(NS_ITTM)) => {
                metadata.push(MetadataChild::IttmAltText(parse_ittm_alt_text(p, &child)?));
            }
            ("styling", Some(NS_TT)) => {
                styling = Some(parse_styling_element(p, &child)?);
            }
            ("layout", Some(NS_TT)) => {
                layout = Some(parse_layout_element(p, &child)?);
            }
            ("resources", Some(NS_TT)) => {
                resources = Some(parse_resources_element(p, &child)?);
            }
            _ => {
                unknown_children.push(*parse_unknown_element(p, &child, 0)?);
            }
        }
    }

    Ok(HeadElement {
        xml_id: attribute_value(node, NS_XML, "id").map(|s| s.to_string()),
        xml_lang: attribute_value(node, NS_XML, "lang").map(|s| s.to_string()),
        xml_space: parse_xml_space(attribute_value(node, NS_XML, "space")),
        xml_base: attribute_value(node, NS_XML, "base").map(|s| s.to_string()),
        foreign_attributes: foreign_attributes(node),
        metadata,
        styling,
        layout,
        resources,
        unknown_children,
    })
}

fn parse_body_element(p: &mut Pull<'_>, node: &StartTag) -> Result<BodyElement> {
    let mut divs = Vec::new();
    let mut metadata = Vec::new();
    let mut animations = Vec::new();
    let mut unknown_children = Vec::new();

    while let Some(child) = p.next_element(node)? {
        let name = child.local();
        let ns = child.namespace();

        match (name, ns) {
            ("div", Some(NS_TT)) => {
                divs.push(parse_div_element(p, &child)?);
            }
            ("metadata", Some(NS_TT)) => {
                metadata.push(MetadataChild::Metadata(*parse_metadata_element(p, &child)?));
            }
            ("title", Some(NS_TTM)) => {
                metadata.push(MetadataChild::TtmTitle(parse_ttm_text(p, &child)?));
            }
            ("desc", Some(NS_TTM)) => {
                metadata.push(MetadataChild::TtmDesc(parse_ttm_text(p, &child)?));
            }
            ("copyright", Some(NS_TTM)) => {
                metadata.push(MetadataChild::TtmCopyright(parse_ttm_text(p, &child)?));
            }
            ("documentMetadata", Some(NS_EBUTTM)) => {
                metadata.push(MetadataChild::EbuttmDocumentMetadata(parse_ebuttm_element(
                    p, &child,
                )?));
            }
            ("conformsToStandard", Some(NS_EBUTTM)) => {
                metadata.push(MetadataChild::EbuttmConformsToStandard(parse_ebuttm_text(
                    p, &child,
                )?));
            }
            ("altText", Some(NS_ITTM)) => {
                metadata.push(MetadataChild::IttmAltText(parse_ittm_alt_text(p, &child)?));
            }
            ("set", Some(NS_TT)) => {
                animations.push(AnimationChild::Set(*parse_set_element(p, &child)?));
            }
            _ => {
                unknown_children.push(*parse_unknown_element(p, &child, 0)?);
            }
        }
    }

    let style_attrs = parse_style_attributes(node);

    Ok(BodyElement {
        xml_id: attribute_value(node, NS_XML, "id").map(|s| s.to_string()),
        xml_lang: attribute_value(node, NS_XML, "lang").map(|s| s.to_string()),
        xml_space: parse_xml_space(attribute_value(node, NS_XML, "space")),
        xml_base: attribute_value(node, NS_XML, "base").map(|s| s.to_string()),
        begin: node.attribute("begin").map(|s| s.to_string()),
        dur: node.attribute("dur").map(|s| s.to_string()),
        end: node.attribute("end").map(|s| s.to_string()),
        time_container: node.attribute("timeContainer").map(|s| s.to_string()),
        region: node.attribute("region").map(|s| s.to_string()),
        style: node.attribute("style").map(|s| s.to_string()),
        animate: node.attribute("animate").map(|s| s.to_string()),
        condition: node.attribute("condition").map(|s| s.to_string()),
        style_attributes: style_attrs,
        foreign_attributes: foreign_attributes(node),
        divs,
        metadata,
        animations,
        unknown_children,
    })
}

fn parse_div_element(p: &mut Pull<'_>, node: &StartTag) -> Result<DivElement> {
    let mut paragraphs = Vec::new();
    let mut images = Vec::new();
    let mut audio = Vec::new();
    let mut metadata = Vec::new();
    let mut animations = Vec::new();
    let mut unknown_children = Vec::new();

    while let Some(child) = p.next_element(node)? {
        let name = child.local();
        let ns = child.namespace();

        match (name, ns) {
            ("p", Some(NS_TT)) => {
                paragraphs.push(parse_p_element(p, &child)?);
            }
            ("image", Some(NS_TT)) => {
                images.push(*parse_image_element(p, &child)?);
            }
            ("audio", Some(NS_TT)) => {
                audio.push(*parse_audio_element(p, &child)?);
            }
            ("metadata", Some(NS_TT)) => {
                metadata.push(MetadataChild::Metadata(*parse_metadata_element(p, &child)?));
            }
            ("altText", Some(NS_ITTM)) => {
                metadata.push(MetadataChild::IttmAltText(parse_ittm_alt_text(p, &child)?));
            }
            ("set", Some(NS_TT)) => {
                animations.push(AnimationChild::Set(*parse_set_element(p, &child)?));
            }
            _ => {
                unknown_children.push(*parse_unknown_element(p, &child, 0)?);
            }
        }
    }

    let style_attrs = parse_style_attributes(node);

    Ok(DivElement {
        xml_id: attribute_value(node, NS_XML, "id").map(|s| s.to_string()),
        xml_lang: attribute_value(node, NS_XML, "lang").map(|s| s.to_string()),
        xml_space: parse_xml_space(attribute_value(node, NS_XML, "space")),
        xml_base: attribute_value(node, NS_XML, "base").map(|s| s.to_string()),
        begin: node.attribute("begin").map(|s| s.to_string()),
        dur: node.attribute("dur").map(|s| s.to_string()),
        end: node.attribute("end").map(|s| s.to_string()),
        time_container: node.attribute("timeContainer").map(|s| s.to_string()),
        region: node.attribute("region").map(|s| s.to_string()),
        style: node.attribute("style").map(|s| s.to_string()),
        animate: node.attribute("animate").map(|s| s.to_string()),
        condition: node.attribute("condition").map(|s| s.to_string()),
        style_attributes: style_attrs,
        smpte_background_image: attribute_value(node, NS_SMPTE, "backgroundImage")
            .map(|s| s.to_string()),
        foreign_attributes: foreign_attributes(node),
        paragraphs,
        images,
        audio,
        metadata,
        animations,
        unknown_children,
    })
}

fn parse_p_element(p: &mut Pull<'_>, node: &StartTag) -> Result<PElement> {
    let mut content: Vec<InlineContent> = Vec::new();
    let mut metadata = Vec::new();
    let mut animations = Vec::new();
    let unknown_children = Vec::new();

    loop {
        match p.next(node)? {
            Item::Text(text) => {
                if let Some(InlineContent::Text(t)) = content.last_mut() {
                    t.push_str(&text);
                } else {
                    content.push(InlineContent::Text(text));
                }
            }
            Item::Start(child) => match (child.local(), child.namespace()) {
                ("span", Some(NS_TT)) => {
                    content.push(InlineContent::Span(parse_span_element(p, &child)?));
                }
                ("br", Some(NS_TT)) => {
                    content.push(InlineContent::Br(Box::new(parse_br_element(p, &child)?)));
                }
                ("image", Some(NS_TT)) => {
                    content.push(InlineContent::Image(parse_image_element(p, &child)?));
                }
                ("audio", Some(NS_TT)) => {
                    content.push(InlineContent::Audio(parse_audio_element(p, &child)?));
                }
                ("metadata", Some(NS_TT)) => {
                    metadata.push(MetadataChild::Metadata(*parse_metadata_element_impl(
                        p, &child,
                    )?));
                }
                ("set", Some(NS_TT)) => {
                    animations.push(AnimationChild::Set(*parse_set_element(p, &child)?));
                }
                _ => {
                    content.push(InlineContent::Unknown(parse_unknown_element(p, &child, 0)?));
                }
            },
            Item::Other => {}
            Item::End => break,
        }
    }

    let style_attrs = parse_style_attributes(node);

    Ok(PElement {
        xml_id: attribute_value(node, NS_XML, "id").map(|s| s.to_string()),
        xml_lang: attribute_value(node, NS_XML, "lang").map(|s| s.to_string()),
        xml_space: parse_xml_space(attribute_value(node, NS_XML, "space")),
        xml_base: attribute_value(node, NS_XML, "base").map(|s| s.to_string()),
        begin: node.attribute("begin").map(|s| s.to_string()),
        dur: node.attribute("dur").map(|s| s.to_string()),
        end: node.attribute("end").map(|s| s.to_string()),
        time_container: node.attribute("timeContainer").map(|s| s.to_string()),
        region: node.attribute("region").map(|s| s.to_string()),
        style: node.attribute("style").map(|s| s.to_string()),
        animate: node.attribute("animate").map(|s| s.to_string()),
        condition: node.attribute("condition").map(|s| s.to_string()),
        style_attributes: style_attrs,
        foreign_attributes: foreign_attributes(node),
        content,
        metadata,
        animations,
        unknown_children,
    })
}

fn parse_span_element(p: &mut Pull<'_>, node: &StartTag) -> Result<Box<SpanElement>> {
    // The nested-content parse is boxed one level deep (see
    // `parse_span_element_impl`'s own note): each recursion level returns a
    // ~1.8 KB struct, and every level the caller's `XmlLimits::max_depth`
    // allows would otherwise put that much on the stack (#1110).
    parse_span_element_impl(p, node)
}

fn parse_span_element_impl(p: &mut Pull<'_>, node: &StartTag) -> Result<Box<SpanElement>> {
    // The walk is an explicit stack of partially-built spans (`open`), not
    // recursion: `SpanElement` is ~1.8 KB and the child *build* must live in the
    // parent's frame, so recursion would put ~1.8 KB per level on the stack
    // and abort a 2 MB test thread (#1110). The public API stays
    // `Vec<InlineContent>`; the nesting depth is the caller's
    // `XmlLimits::max_depth`.

    /// A span whose start tag has been read and whose content is streaming in.
    struct Frame {
        /// The span's start tag (`None` for the root span, which the caller
        /// owns).
        tag: Option<StartTag>,
        content: Vec<InlineContent>,
        metadata: Vec<MetadataChild>,
        animations: Vec<AnimationChild>,
        unknown_children: Vec<UnknownElement>,
    }

    fn new_frame(tag: Option<StartTag>) -> Frame {
        Frame {
            tag,
            content: Vec::new(),
            metadata: Vec::new(),
            animations: Vec::new(),
            unknown_children: Vec::new(),
        }
    }

    let mut open: Vec<Frame> = alloc::vec![new_frame(None)];
    loop {
        let item = {
            let Some(top) = open.last() else {
                return Err(span_walk_invariant("an open span while streaming"));
            };
            p.next(top.tag.as_ref().unwrap_or(node))?
        };
        match item {
            Item::Text(text) => {
                let Some(frame) = open.last_mut() else {
                    return Err(span_walk_invariant("text inside an open span"));
                };
                if let Some(InlineContent::Text(last)) = frame.content.last_mut() {
                    last.push_str(&text);
                } else {
                    frame.content.push(InlineContent::Text(text));
                }
            }
            Item::Start(child) => match (child.local(), child.namespace()) {
                ("span", Some(NS_TT)) => {
                    open.push(new_frame(Some(child)));
                }
                ("br", Some(NS_TT)) => {
                    let br = Box::new(parse_br_element(p, &child)?);
                    let Some(frame) = open.last_mut() else {
                        return Err(span_walk_invariant("inline child inside an open span"));
                    };
                    frame.content.push(InlineContent::Br(br));
                }
                ("image", Some(NS_TT)) => {
                    let image = parse_image_element(p, &child)?;
                    let Some(frame) = open.last_mut() else {
                        return Err(span_walk_invariant("inline child inside an open span"));
                    };
                    frame.content.push(InlineContent::Image(image));
                }
                ("audio", Some(NS_TT)) => {
                    let audio = parse_audio_element(p, &child)?;
                    let Some(frame) = open.last_mut() else {
                        return Err(span_walk_invariant("inline child inside an open span"));
                    };
                    frame.content.push(InlineContent::Audio(audio));
                }
                ("metadata", Some(NS_TT)) => {
                    let meta = MetadataChild::Metadata(*parse_metadata_element(p, &child)?);
                    let Some(frame) = open.last_mut() else {
                        return Err(span_walk_invariant("meta child inside an open span"));
                    };
                    frame.metadata.push(meta);
                }
                ("set", Some(NS_TT)) => {
                    let set = AnimationChild::Set(*parse_set_element(p, &child)?);
                    let Some(frame) = open.last_mut() else {
                        return Err(span_walk_invariant("meta child inside an open span"));
                    };
                    frame.animations.push(set);
                }
                _ => {
                    let unknown = parse_unknown_element(p, &child, 0)?;
                    let Some(frame) = open.last_mut() else {
                        return Err(span_walk_invariant("inline child inside an open span"));
                    };
                    frame.content.push(InlineContent::Unknown(unknown));
                }
            },
            Item::Other => {}
            Item::End => {
                let Some(frame) = open.pop() else {
                    return Err(span_walk_invariant("close without a matching open span"));
                };
                let n = frame.tag.as_ref().unwrap_or(node);
                let style_attrs = parse_style_attributes(n);
                let span = SpanElement {
                    xml_id: attribute_value(n, NS_XML, "id").map(|s| s.to_string()),
                    xml_lang: attribute_value(n, NS_XML, "lang").map(|s| s.to_string()),
                    xml_space: parse_xml_space(attribute_value(n, NS_XML, "space")),
                    xml_base: attribute_value(n, NS_XML, "base").map(|s| s.to_string()),
                    begin: n.attribute("begin").map(|s| s.to_string()),
                    dur: n.attribute("dur").map(|s| s.to_string()),
                    end: n.attribute("end").map(|s| s.to_string()),
                    time_container: n.attribute("timeContainer").map(|s| s.to_string()),
                    region: n.attribute("region").map(|s| s.to_string()),
                    style: n.attribute("style").map(|s| s.to_string()),
                    animate: n.attribute("animate").map(|s| s.to_string()),
                    condition: n.attribute("condition").map(|s| s.to_string()),
                    style_attributes: style_attrs,
                    foreign_attributes: foreign_attributes(n),
                    content: frame.content,
                    metadata: frame.metadata,
                    animations: frame.animations,
                    unknown_children: frame.unknown_children,
                };
                match open.last_mut() {
                    Some(parent) => parent.content.push(InlineContent::Span(Box::new(span))),
                    None => return Ok(Box::new(span)),
                }
            }
        }
    }
}

/// The iterative span walk's push/pop discipline was violated. Unreachable by
/// construction (every `Open` pushes its own `Close`), but reported as an
/// error rather than a panic so hostile input can never abort the parser.
fn span_walk_invariant(what: &'static str) -> Error {
    Error::ConstraintViolation {
        constraint: "Span walk invariant".to_string(),
        detail: what.to_string(),
    }
}
fn parse_br_element(p: &mut Pull<'_>, node: &StartTag) -> Result<BrElement> {
    // `<br>` has no modeled content: consume whatever it holds.
    p.skip(node)?;
    let style_attrs = parse_style_attributes(node);
    Ok(BrElement {
        xml_id: attribute_value(node, NS_XML, "id").map(|s| s.to_string()),
        xml_lang: attribute_value(node, NS_XML, "lang").map(|s| s.to_string()),
        xml_space: parse_xml_space(attribute_value(node, NS_XML, "space")),
        xml_base: attribute_value(node, NS_XML, "base").map(|s| s.to_string()),
        style: node.attribute("style").map(|s| s.to_string()),
        condition: node.attribute("condition").map(|s| s.to_string()),
        ttm_role: attribute_value(node, NS_TTM, "role").map(|s| s.to_string()),
        ttm_role_source: attribute_value(node, NS_TTM, "roleSource").map(|s| s.to_string()),
        style_attributes: style_attrs,
        foreign_attributes: foreign_attributes(node),
    })
}

fn parse_set_element(p: &mut Pull<'_>, node: &StartTag) -> Result<Box<SetElement>> {
    // Boxed return: `SetElement` embeds a full `StyleAttributes` (~1.8 KB),
    // and `<set>` recurses inside `<metadata>` up to `MAX_NESTING_DEPTH`
    // (#1110).
    let style_attrs = parse_style_attributes(node);
    let mut metadata = Vec::new();
    let mut unknown_children = Vec::new();
    while let Some(child) = p.next_element(node)? {
        if child.local() == "metadata" && child.namespace() == Some(NS_TT) {
            metadata.push(MetadataChild::Metadata(*parse_metadata_element(p, &child)?));
        } else {
            unknown_children.push(*parse_unknown_element(p, &child, 0)?);
        }
    }
    Ok(Box::new(SetElement {
        xml_id: attribute_value(node, NS_XML, "id").map(|s| s.to_string()),
        xml_lang: attribute_value(node, NS_XML, "lang").map(|s| s.to_string()),
        xml_space: parse_xml_space(attribute_value(node, NS_XML, "space")),
        xml_base: attribute_value(node, NS_XML, "base").map(|s| s.to_string()),
        begin: node.attribute("begin").map(|s| s.to_string()),
        dur: node.attribute("dur").map(|s| s.to_string()),
        end: node.attribute("end").map(|s| s.to_string()),
        fill: node.attribute("fill").map(|s| s.to_string()),
        repeat_count: node.attribute("repeatCount").map(|s| s.to_string()),
        condition: node.attribute("condition").map(|s| s.to_string()),
        ttm_role: attribute_value(node, NS_TTM, "role").map(|s| s.to_string()),
        ttm_role_source: attribute_value(node, NS_TTM, "roleSource").map(|s| s.to_string()),
        style_attributes: style_attrs,
        foreign_attributes: foreign_attributes(node),
        metadata,
        unknown_children,
    }))
}

fn parse_image_element(p: &mut Pull<'_>, node: &StartTag) -> Result<Box<ImageElement>> {
    // Boxed return (~2 KB struct): `<image>` is inline content, so it nests
    // with `<span>` up to `MAX_NESTING_DEPTH` (#1110).
    let mut metadata = Vec::new();
    let mut animations = Vec::new();
    let mut sources = Vec::new();
    let mut unknown_children = Vec::new();
    // `<image>` carries no character data of its own; the text a shared walk
    // gathers is dropped.
    parse_embedded_children(
        p,
        node,
        &mut metadata,
        &mut animations,
        &mut sources,
        &mut unknown_children,
    )?;

    let style_attrs = parse_style_attributes(node);

    Ok(Box::new(ImageElement {
        xml_id: attribute_value(node, NS_XML, "id").map(|s| s.to_string()),
        xml_lang: attribute_value(node, NS_XML, "lang").map(|s| s.to_string()),
        xml_space: parse_xml_space(attribute_value(node, NS_XML, "space")),
        xml_base: attribute_value(node, NS_XML, "base").map(|s| s.to_string()),
        begin: node.attribute("begin").map(|s| s.to_string()),
        dur: node.attribute("dur").map(|s| s.to_string()),
        end: node.attribute("end").map(|s| s.to_string()),
        time_container: node.attribute("timeContainer").map(|s| s.to_string()),
        region: node.attribute("region").map(|s| s.to_string()),
        style: node.attribute("style").map(|s| s.to_string()),
        animate: node.attribute("animate").map(|s| s.to_string()),
        condition: node.attribute("condition").map(|s| s.to_string()),
        ttm_role: attribute_value(node, NS_TTM, "role").map(|s| s.to_string()),
        ttm_role_source: attribute_value(node, NS_TTM, "roleSource").map(|s| s.to_string()),
        src: node.attribute("src").map(|s| s.to_string()),
        type_: node.attribute("type").map(|s| s.to_string()),
        tts_extent: attribute_value(node, NS_TTS, "extent").map(|s| s.to_string()),
        xlink_href: attribute_value(node, NS_XLINK, "href").map(|s| s.to_string()),
        xlink_role: attribute_value(node, NS_XLINK, "role").map(|s| s.to_string()),
        xlink_arcrole: attribute_value(node, NS_XLINK, "arcrole").map(|s| s.to_string()),
        xlink_title: attribute_value(node, NS_XLINK, "title").map(|s| s.to_string()),
        xlink_show: attribute_value(node, NS_XLINK, "show").map(|s| s.to_string()),
        style_attributes: style_attrs,
        foreign_attributes: foreign_attributes(node),
        metadata,
        animations,
        sources,
        unknown_children,
    }))
}

fn parse_metadata_element(p: &mut Pull<'_>, node: &StartTag) -> Result<Box<MetadataElement>> {
    // The return value is boxed one level deep (see
    // `parse_span_element_impl`): the nesting this parser allows would put a
    // full `MetadataElement` return slot in every frame otherwise (#1110).
    parse_metadata_element_impl(p, node)
}

/// What a structurally-modeled metadata child turned out to be: the typed
/// element when it is well-formed, or — when it has foreign attributes,
/// unmodeled child elements, or an element-only subtree where only text was
/// expected — a lossless unknown capture so the shape is preserved exactly
/// (TTML2 §7.2, #1110/TT-W1).
enum MetaOutcome {
    Child(MetadataChild),
    Unknown(UnknownElement),
}

/// Parse a text-only metadata child (`ttm:title`/`desc`/`copyright`,
/// `ittm:altText`, `ebuttm:conformsToStandard`): it is typed only if it has no
/// foreign attributes and no child elements. The content streams once into a
/// lossless capture, from which the typed form is built when the element turns
/// out to be plain text.
fn parse_pure_text_child(
    p: &mut Pull<'_>,
    node: &StartTag,
    typed: impl FnOnce(&StartTag, String) -> MetadataChild,
) -> Result<MetaOutcome> {
    let scanned = scan_children(p, node, 1)?;
    if !has_foreign_namespace_attributes(node) && !scanned.has_element {
        Ok(MetaOutcome::Child(typed(node, scanned.first_text)))
    } else {
        Ok(MetaOutcome::Unknown(unknown_from(node, scanned.children)))
    }
}

/// `ebuttm:documentMetadata`: typed only if it has no foreign attributes and
/// every child element is a plain-text `ebuttm:conformsToStandard`; otherwise a
/// lossless unknown capture. Each candidate child is captured as it streams
/// past, so either outcome is available at the end without re-reading.
fn parse_document_metadata_child(p: &mut Pull<'_>, node: &StartTag) -> Result<MetaOutcome> {
    let mut nodes: Vec<UnknownNode> = Vec::new();
    let mut typed: Vec<MetadataChild> = Vec::new();
    let mut all_modeled = true;
    loop {
        match p.next(node)? {
            Item::Text(text) => push_text(&mut nodes, text),
            Item::Start(child) => {
                if child.local() == "conformsToStandard" && child.namespace() == Some(NS_EBUTTM) {
                    let scanned = scan_children(p, &child, METADATA_CHILD_DEPTH)?;
                    if !has_foreign_namespace_attributes(&child) && !scanned.has_element {
                        typed.push(MetadataChild::EbuttmConformsToStandard(build_ebuttm_text(
                            &child,
                            scanned.first_text,
                        )));
                    } else {
                        all_modeled = false;
                    }
                    nodes.push(UnknownNode::Element(Box::new(unknown_from(
                        &child,
                        scanned.children,
                    ))));
                } else {
                    all_modeled = false;
                    nodes.push(UnknownNode::Element(parse_unknown_element(p, &child, 1)?));
                }
            }
            Item::Other => {}
            Item::End => break,
        }
    }
    if !has_foreign_namespace_attributes(node) && all_modeled {
        Ok(MetaOutcome::Child(MetadataChild::EbuttmDocumentMetadata(
            EbuttmElement {
                foreign_attributes: Vec::new(),
                children: typed,
                unknown_children: Vec::new(),
                scoped_namespaces: capture_scoped_namespaces(node),
            },
        )))
    } else {
        Ok(MetaOutcome::Unknown(unknown_from(node, nodes)))
    }
}

fn parse_metadata_element_impl(p: &mut Pull<'_>, node: &StartTag) -> Result<Box<MetadataElement>> {
    let mut children = Vec::new();
    let mut unknown_children = Vec::new();

    while let Some(child) = p.next_element(node)? {
        let outcome = match (child.local(), child.namespace()) {
            ("metadata", Some(NS_TT)) => {
                // Moves the boxed child in; drop of a structurally deep
                // tree is a pre-existing concern (see the span drop note).
                MetaOutcome::Child(MetadataChild::Metadata(*parse_metadata_element_impl(
                    p, &child,
                )?))
            }
            ("title", Some(NS_TTM)) => parse_pure_text_child(p, &child, |n, text| {
                MetadataChild::TtmTitle(build_ttm_text(n, text, Vec::new()))
            })?,
            ("desc", Some(NS_TTM)) => parse_pure_text_child(p, &child, |n, text| {
                MetadataChild::TtmDesc(build_ttm_text(n, text, Vec::new()))
            })?,
            ("copyright", Some(NS_TTM)) => parse_pure_text_child(p, &child, |n, text| {
                MetadataChild::TtmCopyright(build_ttm_text(n, text, Vec::new()))
            })?,
            ("agent", Some(NS_TTM)) => {
                MetaOutcome::Child(MetadataChild::TtmAgent(parse_ttm_agent(p, &child)?))
            }
            ("item", Some(NS_TTM)) => {
                MetaOutcome::Child(MetadataChild::TtmItem(parse_ttm_item(p, &child)?))
            }
            ("name", Some(NS_TTM)) => {
                MetaOutcome::Child(MetadataChild::TtmName(parse_ttm_name(p, &child)?))
            }
            ("documentMetadata", Some(NS_EBUTTM)) => parse_document_metadata_child(p, &child)?,
            ("conformsToStandard", Some(NS_EBUTTM)) => {
                parse_pure_text_child(p, &child, |n, text| {
                    MetadataChild::EbuttmConformsToStandard(build_ebuttm_text(n, text))
                })?
            }
            ("altText", Some(NS_ITTM)) => parse_pure_text_child(p, &child, |n, text| {
                MetadataChild::IttmAltText(build_ittm_alt_text(n, text, Vec::new()))
            })?,
            _ => MetaOutcome::Unknown(*parse_unknown_element(p, &child, 0)?),
        };
        match outcome {
            MetaOutcome::Child(c) => children.push(c),
            MetaOutcome::Unknown(u) => unknown_children.push(u),
        }
    }

    Ok(Box::new(MetadataElement {
        xml_id: attribute_value(node, NS_XML, "id").map(|s| s.to_string()),
        xml_lang: attribute_value(node, NS_XML, "lang").map(|s| s.to_string()),
        xml_space: parse_xml_space(attribute_value(node, NS_XML, "space")),
        xml_base: attribute_value(node, NS_XML, "base").map(|s| s.to_string()),
        condition: node.attribute("condition").map(|s| s.to_string()),
        foreign_attributes: foreign_attributes(node),
        children,
        unknown_children,
        scoped_namespaces: capture_scoped_namespaces(node),
    }))
}

fn parse_ttm_text(p: &mut Pull<'_>, node: &StartTag) -> Result<TtmTextElement> {
    let (text, unknown_children) = read_text_and_unknowns(p, node, 0)?;
    Ok(build_ttm_text(node, text, unknown_children))
}

fn build_ttm_text(
    node: &StartTag,
    text: String,
    unknown_children: Vec<UnknownElement>,
) -> TtmTextElement {
    TtmTextElement {
        xml_id: attribute_value(node, NS_XML, "id").map(|s| s.to_string()),
        xml_lang: attribute_value(node, NS_XML, "lang").map(|s| s.to_string()),
        xml_space: parse_xml_space(attribute_value(node, NS_XML, "space")),
        xml_base: attribute_value(node, NS_XML, "base").map(|s| s.to_string()),
        condition: node.attribute("condition").map(|s| s.to_string()),
        text,
        foreign_attributes: foreign_attributes(node),
        unknown_children,
        scoped_namespaces: capture_scoped_namespaces(node),
    }
}

fn parse_ttm_agent(p: &mut Pull<'_>, node: &StartTag) -> Result<TtmAgentElement> {
    let mut names = Vec::new();
    let mut unknown_children = Vec::new();
    while let Some(child) = p.next_element(node)? {
        if child.local() == "name" && child.namespace() == Some(NS_TTM) {
            names.push(parse_ttm_name(p, &child)?);
        } else {
            unknown_children.push(*parse_unknown_element(p, &child, 0)?);
        }
    }
    Ok(TtmAgentElement {
        xml_id: attribute_value(node, NS_XML, "id").map(|s| s.to_string()),
        xml_lang: attribute_value(node, NS_XML, "lang").map(|s| s.to_string()),
        xml_space: parse_xml_space(attribute_value(node, NS_XML, "space")),
        xml_base: attribute_value(node, NS_XML, "base").map(|s| s.to_string()),
        condition: node.attribute("condition").map(|s| s.to_string()),
        type_: node.attribute("type").map(|s| s.to_string()),
        names,
        foreign_attributes: foreign_attributes(node),
        unknown_children,
        scoped_namespaces: capture_scoped_namespaces(node),
    })
}

fn parse_ttm_name(p: &mut Pull<'_>, node: &StartTag) -> Result<TtmNameElement> {
    let (text, unknown_children) = read_text_and_unknowns(p, node, 0)?;
    Ok(TtmNameElement {
        xml_id: attribute_value(node, NS_XML, "id").map(|s| s.to_string()),
        xml_lang: attribute_value(node, NS_XML, "lang").map(|s| s.to_string()),
        xml_space: parse_xml_space(attribute_value(node, NS_XML, "space")),
        xml_base: attribute_value(node, NS_XML, "base").map(|s| s.to_string()),
        condition: node.attribute("condition").map(|s| s.to_string()),
        type_: node.attribute("type").map(|s| s.to_string()),
        text,
        foreign_attributes: foreign_attributes(node),
        unknown_children,
        scoped_namespaces: capture_scoped_namespaces(node),
    })
}

fn parse_ttm_item(p: &mut Pull<'_>, node: &StartTag) -> Result<TtmItemElement> {
    let mut items = Vec::new();
    let mut text_parts = String::new();
    let mut unknown_children = Vec::new();

    loop {
        match p.next(node)? {
            Item::Text(t) => text_parts.push_str(&t),
            Item::Start(child) => {
                if child.local() == "item" && child.namespace() == Some(NS_TTM) {
                    items.push(parse_ttm_item(p, &child)?);
                } else {
                    unknown_children.push(*parse_unknown_element(p, &child, 0)?);
                }
            }
            Item::Other => {}
            Item::End => break,
        }
    }

    Ok(TtmItemElement {
        xml_id: attribute_value(node, NS_XML, "id").map(|s| s.to_string()),
        xml_lang: attribute_value(node, NS_XML, "lang").map(|s| s.to_string()),
        xml_space: parse_xml_space(attribute_value(node, NS_XML, "space")),
        xml_base: attribute_value(node, NS_XML, "base").map(|s| s.to_string()),
        condition: node.attribute("condition").map(|s| s.to_string()),
        name: node.attribute("name").map(|s| s.to_string()),
        text: if text_parts.is_empty() {
            None
        } else {
            Some(text_parts)
        },
        items,
        foreign_attributes: foreign_attributes(node),
        unknown_children,
        scoped_namespaces: capture_scoped_namespaces(node),
    })
}

fn parse_ittm_alt_text(p: &mut Pull<'_>, node: &StartTag) -> Result<IttmAltTextElement> {
    let (text, unknown_children) = read_text_and_unknowns(p, node, 0)?;
    Ok(build_ittm_alt_text(node, text, unknown_children))
}

fn build_ittm_alt_text(
    node: &StartTag,
    text: String,
    unknown_children: Vec<UnknownElement>,
) -> IttmAltTextElement {
    IttmAltTextElement {
        xml_id: attribute_value(node, NS_XML, "id").map(|s| s.to_string()),
        xml_lang: attribute_value(node, NS_XML, "lang").map(|s| s.to_string()),
        xml_space: parse_xml_space(attribute_value(node, NS_XML, "space")),
        xml_base: attribute_value(node, NS_XML, "base").map(|s| s.to_string()),
        foreign_attributes: foreign_attributes(node),
        unknown_children,
        text,
        scoped_namespaces: capture_scoped_namespaces(node),
    }
}

fn parse_ebuttm_element(p: &mut Pull<'_>, node: &StartTag) -> Result<EbuttmElement> {
    let mut children = Vec::new();
    let mut unknown_children = Vec::new();
    while let Some(child) = p.next_element(node)? {
        let name = child.local();
        let ns = child.namespace();

        if name == "conformsToStandard" && ns == Some(NS_EBUTTM) {
            children.push(MetadataChild::EbuttmConformsToStandard(parse_ebuttm_text(
                p, &child,
            )?));
        } else {
            unknown_children.push(*parse_unknown_element(p, &child, 0)?);
        }
    }
    Ok(EbuttmElement {
        foreign_attributes: foreign_attributes(node),
        children,
        unknown_children,
        scoped_namespaces: capture_scoped_namespaces(node),
    })
}

fn parse_ebuttm_text(p: &mut Pull<'_>, node: &StartTag) -> Result<EbuttmTextElement> {
    let text = read_first_text(p, node)?;
    Ok(build_ebuttm_text(node, text))
}

fn build_ebuttm_text(node: &StartTag, text: String) -> EbuttmTextElement {
    EbuttmTextElement {
        foreign_attributes: foreign_attributes(node),
        text,
        scoped_namespaces: capture_scoped_namespaces(node),
    }
}

fn parse_styling_element(p: &mut Pull<'_>, node: &StartTag) -> Result<StylingElement> {
    let mut initials = Vec::new();
    let mut styles = Vec::new();
    let mut unknown_children = Vec::new();

    while let Some(child) = p.next_element(node)? {
        let name = child.local();
        let ns = child.namespace();

        match (name, ns) {
            ("initial", Some(NS_TT)) => {
                initials.push(parse_initial_element(p, &child)?);
            }
            ("style", Some(NS_TT)) => {
                styles.push(parse_style_element(p, &child)?);
            }
            _ => {
                unknown_children.push(*parse_unknown_element(p, &child, 0)?);
            }
        }
    }

    Ok(StylingElement {
        xml_id: attribute_value(node, NS_XML, "id").map(|s| s.to_string()),
        xml_lang: attribute_value(node, NS_XML, "lang").map(|s| s.to_string()),
        xml_space: parse_xml_space(attribute_value(node, NS_XML, "space")),
        xml_base: attribute_value(node, NS_XML, "base").map(|s| s.to_string()),
        initials,
        styles,
        foreign_attributes: foreign_attributes(node),
        unknown_children,
    })
}

fn parse_initial_element(p: &mut Pull<'_>, node: &StartTag) -> Result<InitialElement> {
    let unknown_children = read_unknown_elements(p, node)?;
    Ok(InitialElement {
        xml_id: attribute_value(node, NS_XML, "id").map(|s| s.to_string()),
        xml_lang: attribute_value(node, NS_XML, "lang").map(|s| s.to_string()),
        xml_space: parse_xml_space(attribute_value(node, NS_XML, "space")),
        xml_base: attribute_value(node, NS_XML, "base").map(|s| s.to_string()),
        condition: node.attribute("condition").map(|s| s.to_string()),
        style_attributes: parse_style_attributes(node),
        foreign_attributes: foreign_attributes(node),
        unknown_children,
    })
}

fn parse_style_element(p: &mut Pull<'_>, node: &StartTag) -> Result<StyleElement> {
    let unknown_children = read_unknown_elements(p, node)?;
    Ok(StyleElement {
        xml_id: attribute_value(node, NS_XML, "id").map(|s| s.to_string()),
        xml_lang: attribute_value(node, NS_XML, "lang").map(|s| s.to_string()),
        xml_space: parse_xml_space(attribute_value(node, NS_XML, "space")),
        xml_base: attribute_value(node, NS_XML, "base").map(|s| s.to_string()),
        condition: node.attribute("condition").map(|s| s.to_string()),
        style: node.attribute("style").map(|s| s.to_string()),
        style_attributes: parse_style_attributes(node),
        foreign_attributes: foreign_attributes(node),
        unknown_children,
    })
}

fn parse_layout_element(p: &mut Pull<'_>, node: &StartTag) -> Result<LayoutElement> {
    let mut regions = Vec::new();
    let mut unknown_children = Vec::new();
    while let Some(child) = p.next_element(node)? {
        if child.local() == "region" && child.namespace() == Some(NS_TT) {
            regions.push(parse_region_element(p, &child)?);
        } else {
            unknown_children.push(*parse_unknown_element(p, &child, 0)?);
        }
    }

    Ok(LayoutElement {
        xml_id: attribute_value(node, NS_XML, "id").map(|s| s.to_string()),
        xml_lang: attribute_value(node, NS_XML, "lang").map(|s| s.to_string()),
        xml_space: parse_xml_space(attribute_value(node, NS_XML, "space")),
        xml_base: attribute_value(node, NS_XML, "base").map(|s| s.to_string()),
        foreign_attributes: foreign_attributes(node),
        unknown_children,
        regions,
    })
}

fn parse_region_element(p: &mut Pull<'_>, node: &StartTag) -> Result<RegionElement> {
    let style_attrs = parse_style_attributes(node);
    // §11.1.2 content: Metadata.class*, Animation.class*, style*
    let mut metadata = Vec::new();
    let mut animations = Vec::new();
    let mut styles = Vec::new();
    let mut unknown_children = Vec::new();
    while let Some(child) = p.next_element(node)? {
        let name = child.local();
        let ns = child.namespace();
        match (name, ns) {
            ("metadata", Some(NS_TT)) => {
                metadata.push(MetadataChild::Metadata(*parse_metadata_element(p, &child)?));
            }
            ("set", Some(NS_TT)) => {
                animations.push(AnimationChild::Set(*parse_set_element(p, &child)?));
            }
            ("style", Some(NS_TT)) => {
                styles.push(parse_style_element(p, &child)?);
            }
            _ => {
                unknown_children.push(*parse_unknown_element(p, &child, 0)?);
            }
        }
    }

    Ok(RegionElement {
        xml_id: attribute_value(node, NS_XML, "id").map(|s| s.to_string()),
        xml_lang: attribute_value(node, NS_XML, "lang").map(|s| s.to_string()),
        xml_space: parse_xml_space(attribute_value(node, NS_XML, "space")),
        xml_base: attribute_value(node, NS_XML, "base").map(|s| s.to_string()),
        begin: node.attribute("begin").map(|s| s.to_string()),
        dur: node.attribute("dur").map(|s| s.to_string()),
        end: node.attribute("end").map(|s| s.to_string()),
        time_container: node.attribute("timeContainer").map(|s| s.to_string()),
        style: node.attribute("style").map(|s| s.to_string()),
        animate: node.attribute("animate").map(|s| s.to_string()),
        condition: node.attribute("condition").map(|s| s.to_string()),
        ttm_role: attribute_value(node, NS_TTM, "role").map(|s| s.to_string()),
        ttm_role_source: attribute_value(node, NS_TTM, "roleSource").map(|s| s.to_string()),
        style_attributes: style_attrs,
        foreign_attributes: foreign_attributes(node),
        metadata,
        animations,
        styles,
        unknown_children,
    })
}

/// Shared child walk for `audio`/`image`: metadata, `set` animations,
/// `source` elements, and anything else preserved as an unknown subtree
/// (TTML2 §9.1 content model `Metadata.class*, Animation.class*, source*`).
fn parse_embedded_children(
    p: &mut Pull<'_>,
    node: &StartTag,
    metadata: &mut Vec<MetadataChild>,
    animations: &mut Vec<AnimationChild>,
    sources: &mut Vec<SourceElement>,
    unknown_children: &mut Vec<UnknownElement>,
) -> Result<String> {
    let mut text_parts = String::new();
    loop {
        match p.next(node)? {
            Item::Text(text) => text_parts.push_str(&text),
            Item::Start(child) => match (child.local(), child.namespace()) {
                ("metadata", Some(NS_TT)) => {
                    metadata.push(MetadataChild::Metadata(*parse_metadata_element(p, &child)?));
                }
                ("altText", Some(NS_ITTM)) => {
                    metadata.push(MetadataChild::IttmAltText(parse_ittm_alt_text(p, &child)?));
                }
                ("set", Some(NS_TT)) => {
                    animations.push(AnimationChild::Set(*parse_set_element(p, &child)?));
                }
                ("source", Some(NS_TT)) => {
                    sources.push(parse_source_element(p, &child)?);
                }
                _ => {
                    unknown_children.push(*parse_unknown_element(p, &child, 0)?);
                }
            },
            Item::Other => {}
            Item::End => return Ok(text_parts),
        }
    }
}

fn parse_audio_element(p: &mut Pull<'_>, node: &StartTag) -> Result<Box<AudioElement>> {
    // Boxed return: `<audio>` is inline content and nests with `<span>` up
    // to `MAX_NESTING_DEPTH` (#1110).
    let mut metadata = Vec::new();
    let mut animations = Vec::new();
    let mut sources = Vec::new();
    let mut unknown_children = Vec::new();
    let text_parts = parse_embedded_children(
        p,
        node,
        &mut metadata,
        &mut animations,
        &mut sources,
        &mut unknown_children,
    )?;
    let style_attrs = parse_style_attributes(node);
    Ok(Box::new(AudioElement {
        xml_id: attribute_value(node, NS_XML, "id").map(|s| s.to_string()),
        xml_lang: attribute_value(node, NS_XML, "lang").map(|s| s.to_string()),
        xml_space: parse_xml_space(attribute_value(node, NS_XML, "space")),
        xml_base: attribute_value(node, NS_XML, "base").map(|s| s.to_string()),
        begin: node.attribute("begin").map(|s| s.to_string()),
        dur: node.attribute("dur").map(|s| s.to_string()),
        end: node.attribute("end").map(|s| s.to_string()),
        clip_begin: node.attribute("clipBegin").map(|s| s.to_string()),
        clip_end: node.attribute("clipEnd").map(|s| s.to_string()),
        time_container: node.attribute("timeContainer").map(|s| s.to_string()),
        region: node.attribute("region").map(|s| s.to_string()),
        style: node.attribute("style").map(|s| s.to_string()),
        animate: node.attribute("animate").map(|s| s.to_string()),
        condition: node.attribute("condition").map(|s| s.to_string()),
        src: node.attribute("src").map(|s| s.to_string()),
        ttm_role: attribute_value(node, NS_TTM, "role").map(|s| s.to_string()),
        ttm_role_source: attribute_value(node, NS_TTM, "roleSource").map(|s| s.to_string()),
        type_: node.attribute("type").map(|s| s.to_string()),
        style_attributes: style_attrs,
        foreign_attributes: foreign_attributes(node),
        metadata,
        animations,
        sources,
        text: if text_parts.trim().is_empty() {
            None
        } else {
            Some(text_parts)
        },
        unknown_children,
    }))
}

fn parse_chunk_element(p: &mut Pull<'_>, node: &StartTag) -> Result<ChunkElement> {
    let text = read_first_text(p, node)?;
    Ok(ChunkElement {
        xml_id: attribute_value(node, NS_XML, "id").map(|s| s.to_string()),
        condition: node.attribute("condition").map(|s| s.to_string()),
        encoding: node.attribute("encoding").map(|s| s.to_string()),
        length: node.attribute("length").map(|s| s.to_string()),
        xml_base: attribute_value(node, NS_XML, "base").map(|s| s.to_string()),
        text: if text.is_empty() { None } else { Some(text) },
        foreign_attributes: foreign_attributes(node),
    })
}

/// Stream over `node`'s content and return the text of its first child *if that
/// child is character data* (empty otherwise), plus every child element
/// captured as an [`UnknownElement`] at nesting depth `depth`; comments are
/// passed over.
fn read_text_and_unknowns(
    p: &mut Pull<'_>,
    node: &StartTag,
    depth: usize,
) -> Result<(String, Vec<UnknownElement>)> {
    let mut text = String::new();
    let mut unknown_children = Vec::new();
    let mut first = true;
    loop {
        match p.next(node)? {
            Item::Text(t) => {
                if first {
                    text = t;
                }
            }
            Item::Start(child) => {
                unknown_children.push(*parse_unknown_element(p, &child, depth)?);
            }
            Item::Other => {}
            Item::End => return Ok((text, unknown_children)),
        }
        first = false;
    }
}

/// Every child element of `node` captured as an [`UnknownElement`] (character
/// data between them is ignored).
fn read_unknown_elements(p: &mut Pull<'_>, node: &StartTag) -> Result<Vec<UnknownElement>> {
    let mut out = Vec::new();
    while let Some(child) = p.next_element(node)? {
        out.push(*parse_unknown_element(p, &child, 0)?);
    }
    Ok(out)
}

/// Like [`read_text_and_unknowns`] but child elements are consumed and dropped
/// (the elements that use this model no child content).
fn read_first_text(p: &mut Pull<'_>, node: &StartTag) -> Result<String> {
    let mut text = String::new();
    let mut first = true;
    loop {
        match p.next(node)? {
            Item::Text(t) => {
                if first {
                    text = t;
                }
            }
            Item::Start(child) => p.skip(&child)?,
            Item::Other => {}
            Item::End => return Ok(text),
        }
        first = false;
    }
}

fn parse_data_element(p: &mut Pull<'_>, node: &StartTag) -> Result<Box<DataElement>> {
    // Boxed return: `<data>` recurses through `<source><data>…` up to
    // `MAX_NESTING_DEPTH` (#1110).
    let mut metadata = Vec::new();
    let mut chunks = Vec::new();
    let mut sources = Vec::new();
    let mut unknown_children = Vec::new();
    let mut text_parts = String::new();
    loop {
        let child = match p.next(node)? {
            Item::Text(t) => {
                text_parts.push_str(&t);
                continue;
            }
            Item::Start(child) => child,
            Item::Other => continue,
            Item::End => break,
        };
        match (child.local(), child.namespace()) {
            ("metadata", Some(NS_TT)) => {
                metadata.push(MetadataChild::Metadata(*parse_metadata_element(p, &child)?));
            }
            ("chunk", Some(NS_TT)) => {
                chunks.push(parse_chunk_element(p, &child)?);
            }
            ("source", Some(NS_TT)) => {
                sources.push(parse_source_element(p, &child)?);
            }
            _ => {
                unknown_children.push(*parse_unknown_element(p, &child, 0)?);
            }
        }
    }
    Ok(Box::new(DataElement {
        xml_id: attribute_value(node, NS_XML, "id").map(|s| s.to_string()),
        xml_lang: attribute_value(node, NS_XML, "lang").map(|s| s.to_string()),
        xml_space: parse_xml_space(attribute_value(node, NS_XML, "space")),
        xml_base: attribute_value(node, NS_XML, "base").map(|s| s.to_string()),
        condition: node.attribute("condition").map(|s| s.to_string()),
        encoding: node.attribute("encoding").map(|s| s.to_string()),
        format: node.attribute("format").map(|s| s.to_string()),
        length: node.attribute("length").map(|s| s.to_string()),
        src: node.attribute("src").map(|s| s.to_string()),
        type_: node.attribute("type").map(|s| s.to_string()),
        ttm_role: attribute_value(node, NS_TTM, "role").map(|s| s.to_string()),
        ttm_role_source: attribute_value(node, NS_TTM, "roleSource").map(|s| s.to_string()),
        text: if text_parts.trim().is_empty() {
            None
        } else {
            Some(text_parts)
        },
        foreign_attributes: foreign_attributes(node),
        metadata,
        chunks,
        sources,
        unknown_children,
    }))
}

fn parse_font_element(p: &mut Pull<'_>, node: &StartTag) -> Result<FontElement> {
    let mut metadata = Vec::new();
    let mut animations = Vec::new();
    let mut sources = Vec::new();
    let mut unknown_children = Vec::new();
    while let Some(child) = p.next_element(node)? {
        let name = child.local();
        let ns = child.namespace();
        match (name, ns) {
            ("metadata", Some(NS_TT)) => {
                metadata.push(MetadataChild::Metadata(*parse_metadata_element(p, &child)?));
            }
            ("source", Some(NS_TT)) => {
                sources.push(parse_source_element(p, &child)?);
            }
            ("set", Some(NS_TT)) => {
                animations.push(AnimationChild::Set(*parse_set_element(p, &child)?));
            }
            _ => {
                unknown_children.push(*parse_unknown_element(p, &child, 0)?);
            }
        }
    }
    Ok(FontElement {
        xml_id: attribute_value(node, NS_XML, "id").map(|s| s.to_string()),
        xml_lang: attribute_value(node, NS_XML, "lang").map(|s| s.to_string()),
        xml_space: parse_xml_space(attribute_value(node, NS_XML, "space")),
        xml_base: attribute_value(node, NS_XML, "base").map(|s| s.to_string()),
        condition: node.attribute("condition").map(|s| s.to_string()),
        family: node.attribute("family").map(|s| s.to_string()),
        range: node.attribute("range").map(|s| s.to_string()),
        style_: node.attribute("style").map(|s| s.to_string()),
        src: node.attribute("src").map(|s| s.to_string()),
        type_: node.attribute("type").map(|s| s.to_string()),
        weight: node.attribute("weight").map(|s| s.to_string()),
        ttm_role: attribute_value(node, NS_TTM, "role").map(|s| s.to_string()),
        ttm_role_source: attribute_value(node, NS_TTM, "roleSource").map(|s| s.to_string()),
        foreign_attributes: foreign_attributes(node),
        metadata,
        animations,
        sources,
        unknown_children,
    })
}

fn parse_resources_element(p: &mut Pull<'_>, node: &StartTag) -> Result<ResourcesElement> {
    let mut metadata = Vec::new();
    let mut data = Vec::new();
    let mut images = Vec::new();
    let mut audio = Vec::new();
    let mut fonts = Vec::new();
    let mut unknown_children = Vec::new();
    while let Some(child) = p.next_element(node)? {
        let name = child.local();
        let ns = child.namespace();
        match (name, ns) {
            ("metadata", Some(NS_TT)) => {
                metadata.push(MetadataChild::Metadata(*parse_metadata_element(p, &child)?));
            }
            ("data", Some(NS_TT)) => {
                data.push(*parse_data_element(p, &child)?);
            }
            ("image", Some(NS_TT)) => {
                images.push(*parse_image_element(p, &child)?);
            }
            ("audio", Some(NS_TT)) => {
                audio.push(*parse_audio_element(p, &child)?);
            }
            ("font", Some(NS_TT)) => {
                fonts.push(parse_font_element(p, &child)?);
            }
            _ => {
                unknown_children.push(*parse_unknown_element(p, &child, 0)?);
            }
        }
    }
    Ok(ResourcesElement {
        xml_id: attribute_value(node, NS_XML, "id").map(|s| s.to_string()),
        xml_lang: attribute_value(node, NS_XML, "lang").map(|s| s.to_string()),
        xml_space: parse_xml_space(attribute_value(node, NS_XML, "space")),
        xml_base: attribute_value(node, NS_XML, "base").map(|s| s.to_string()),
        foreign_attributes: foreign_attributes(node),
        metadata,
        data,
        images,
        audio,
        fonts,
        unknown_children,
    })
}

fn parse_source_element(p: &mut Pull<'_>, node: &StartTag) -> Result<SourceElement> {
    let mut metadata = Vec::new();
    let mut data = None;
    let mut unknown_children = Vec::new();
    while let Some(child) = p.next_element(node)? {
        let name = child.local();
        let ns = child.namespace();
        match (name, ns) {
            ("metadata", Some(NS_TT)) => {
                metadata.push(MetadataChild::Metadata(*parse_metadata_element(p, &child)?));
            }
            ("data", Some(NS_TT)) => {
                data = Some(parse_data_element(p, &child)?);
            }
            _ => {
                unknown_children.push(*parse_unknown_element(p, &child, 0)?);
            }
        }
    }
    Ok(SourceElement {
        xml_id: attribute_value(node, NS_XML, "id").map(|s| s.to_string()),
        xml_lang: attribute_value(node, NS_XML, "lang").map(|s| s.to_string()),
        xml_space: parse_xml_space(attribute_value(node, NS_XML, "space")),
        xml_base: attribute_value(node, NS_XML, "base").map(|s| s.to_string()),
        condition: node.attribute("condition").map(|s| s.to_string()),
        format: node.attribute("format").map(|s| s.to_string()),
        src: node.attribute("src").map(|s| s.to_string()),
        type_: node.attribute("type").map(|s| s.to_string()),
        ttm_role: attribute_value(node, NS_TTM, "role").map(|s| s.to_string()),
        ttm_role_source: attribute_value(node, NS_TTM, "roleSource").map(|s| s.to_string()),
        foreign_attributes: foreign_attributes(node),
        metadata,
        data,
        unknown_children,
    })
}

fn parse_xml_space(value: Option<&str>) -> Option<XmlSpace> {
    match value {
        Some("preserve") => Some(XmlSpace::Preserve),
        Some("default") => Some(XmlSpace::Default),
        _ => None,
    }
}
