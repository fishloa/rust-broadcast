use super::super::*;
use super::namespaces::*;
use broadcast_common::xml_chars::WriteOutcome;
use quick_xml::events::BytesStart;

/// Serialize the root `<tt>` element — TTML2 §8.1.1.
pub(crate) fn serialize_tt_element(
    tt: &TtElement,
    w: &mut W,
    indent: usize,
    ns: &mut NamespaceMap<'_>,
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
    for (prefix, uri) in ns.extra_bindings() {
        push_attr(&mut t, &format!("xmlns:{prefix}"), uri);
    }

    serialize_core_attributes(&mut t, &tt.core)?;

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
pub(crate) fn serialize_unknown_element(
    elem: &UnknownElement,
    w: &mut W,
    indent: usize,
    ns: &mut NamespaceMap<'_>,
) -> WriteOutcome {
    let uri = elem.namespace.as_deref().unwrap_or("");
    let prefixed = elem.prefix.as_deref().is_some_and(|p| !p.is_empty());
    let name = if uri == NS_XML || (prefixed && !uri.is_empty()) {
        ns.qualified(elem.prefix.as_deref(), uri, &elem.local_name)?
    } else {
        checked(elem.local_name.clone(), &elem.local_name)?
    };

    put_indent(w, indent)?;
    let mut t = BytesStart::new(name.as_str());
    // An unprefixed element is in the *default* namespace; if that is not the
    // one currently in scope (`<tt>` declares the TT namespace) it needs its
    // own `xmlns`, or it would silently change namespace on output.
    let mut outer_default = None;
    if !name.contains(':') && ns.default_ns != uri {
        if uri == NS_XMLNS {
            return Err(unwritable(&elem.local_name));
        }
        push_attr(&mut t, "xmlns", uri);
        outer_default = Some(core::mem::replace(&mut ns.default_ns, String::from(uri)));
    }
    serialize_ns_attrs(&mut t, &elem.attributes, ns)?;
    serialize_unknown_content(elem, w, indent, t, &name, ns)?;
    if let Some(outer) = outer_default {
        ns.default_ns = outer;
    }
    Ok(())
}

fn serialize_unknown_content(
    elem: &UnknownElement,
    w: &mut W,
    indent: usize,
    t: BytesStart<'_>,
    name: &str,
    ns: &mut NamespaceMap<'_>,
) -> WriteOutcome {
    if elem.children.is_empty() {
        return empty_line(w, t);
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
        return end_inline_line(w, name);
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
        return end_inline_line(w, name);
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
    end_line(w, indent, name)
}

/// Serialize `<head>` — TTML2 §8.1.2.
pub(crate) fn serialize_head_element(
    head: &HeadElement,
    w: &mut W,
    indent: usize,
    ns: &mut NamespaceMap<'_>,
) -> WriteOutcome {
    put_indent(w, indent)?;
    let mut t = BytesStart::new("head");
    serialize_core_attributes(&mut t, &head.core)?;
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
pub(crate) fn serialize_body_element(
    body: &BodyElement,
    w: &mut W,
    indent: usize,
    ns: &mut NamespaceMap<'_>,
) -> WriteOutcome {
    put_indent(w, indent)?;
    let mut t = BytesStart::new("body");
    serialize_timing_attributes(&mut t, &body.timing)?;
    serialize_binding_attributes(&mut t, &body.binding)?;
    serialize_style_attrs(&body.style_attributes, &mut t)?;
    serialize_core_attributes(&mut t, &body.core)?;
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
pub(crate) fn serialize_div_element(
    div: &DivElement,
    w: &mut W,
    indent: usize,
    ns: &mut NamespaceMap<'_>,
) -> WriteOutcome {
    put_indent(w, indent)?;
    let mut t = BytesStart::new("div");
    serialize_timing_attributes(&mut t, &div.timing)?;
    serialize_binding_attributes(&mut t, &div.binding)?;
    serialize_style_attrs(&div.style_attributes, &mut t)?;
    serialize_opt_attr(&mut t, "smpte:backgroundImage", &div.smpte_background_image)?;
    serialize_core_attributes(&mut t, &div.core)?;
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
pub(crate) fn serialize_p_element(
    p: &PElement,
    w: &mut W,
    indent: usize,
    ns: &mut NamespaceMap<'_>,
) -> WriteOutcome {
    put_indent(w, indent)?;
    let mut t = BytesStart::new("p");
    serialize_timing_attributes(&mut t, &p.timing)?;
    serialize_binding_attributes(&mut t, &p.binding)?;
    serialize_style_attrs(&p.style_attributes, &mut t)?;
    serialize_core_attributes(&mut t, &p.core)?;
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
pub(crate) fn serialize_inline_content(
    content: &InlineContent,
    w: &mut W,
    ns: &mut NamespaceMap<'_>,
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
                serialize_timing_attributes(&mut t, &span.timing)?;
                serialize_binding_attributes(&mut t, &span.binding)?;
                serialize_style_attrs(&span.style_attributes, &mut t)?;
                serialize_core_attributes(&mut t, &span.core)?;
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
                serialize_ttm_attributes(&mut t, &br.ttm)?;
                serialize_core_attributes(&mut t, &br.core)?;
                serialize_style_attrs(&br.style_attributes, &mut t)?;
                serialize_ns_attrs(&mut t, &br.foreign_attributes, ns)?;
                empty_inline(w, t)?;
            }
            Frame::Node(InlineContent::Image(img)) => {
                serialize_image_element(img, w, 0, ns)?;
            }
            Frame::Node(InlineContent::Audio(audio)) => {
                serialize_audio_element(audio, w, 0, ns)?;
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

/// The `<image>` attribute set.
pub(crate) fn serialize_image_attrs(
    image: &ImageElement,
    t: &mut BytesStart<'_>,
    ns: &mut NamespaceMap<'_>,
) -> WriteOutcome {
    serialize_timing_attributes(t, &image.timing)?;
    serialize_binding_attributes(t, &image.binding)?;
    serialize_ttm_attributes(t, &image.ttm)?;
    serialize_opt_attr(t, "src", &image.src)?;
    serialize_opt_attr(t, "type", &image.type_)?;
    serialize_style_attrs(&image.style_attributes, t)?;
    serialize_opt_attr(t, "xlink:href", &image.xlink_href)?;
    serialize_opt_attr(t, "xlink:role", &image.xlink_role)?;
    serialize_opt_attr(t, "xlink:arcrole", &image.xlink_arcrole)?;
    serialize_opt_attr(t, "xlink:title", &image.xlink_title)?;
    serialize_opt_attr(t, "xlink:show", &image.xlink_show)?;
    serialize_core_attributes(t, &image.core)?;
    serialize_ns_attrs(t, &image.foreign_attributes, ns)
}

/// The `<audio>` attribute set.
pub(crate) fn serialize_audio_attrs(
    audio: &AudioElement,
    t: &mut BytesStart<'_>,
    ns: &mut NamespaceMap<'_>,
) -> WriteOutcome {
    serialize_timing_attributes(t, &audio.timing)?;
    serialize_opt_attr(t, "clipBegin", &audio.clip_begin)?;
    serialize_opt_attr(t, "clipEnd", &audio.clip_end)?;
    serialize_binding_attributes(t, &audio.binding)?;
    serialize_ttm_attributes(t, &audio.ttm)?;
    serialize_opt_attr(t, "src", &audio.src)?;
    serialize_opt_attr(t, "type", &audio.type_)?;
    serialize_style_attrs(&audio.style_attributes, t)?;
    serialize_core_attributes(t, &audio.core)?;
    serialize_ns_attrs(t, &audio.foreign_attributes, ns)
}

/// Serialize an `<image>` child of `<div>`/`<resources>` (TTML2 §9.1.5).
pub(crate) fn serialize_image_element(
    image: &ImageElement,
    w: &mut W,
    indent: usize,
    ns: &mut NamespaceMap<'_>,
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
pub(crate) fn serialize_audio_element(
    audio: &AudioElement,
    w: &mut W,
    indent: usize,
    ns: &mut NamespaceMap<'_>,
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
pub(crate) fn serialize_resources_element(
    resources: &ResourcesElement,
    w: &mut W,
    indent: usize,
    ns: &mut NamespaceMap<'_>,
) -> WriteOutcome {
    put_indent(w, indent)?;
    let mut t = BytesStart::new("resources");
    serialize_core_attributes(&mut t, &resources.core)?;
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
pub(crate) fn serialize_data_element(
    data: &DataElement,
    w: &mut W,
    indent: usize,
    ns: &mut NamespaceMap<'_>,
) -> WriteOutcome {
    put_indent(w, indent)?;
    let mut t = BytesStart::new("data");
    serialize_core_attributes(&mut t, &data.core)?;
    serialize_opt_attr(&mut t, "condition", &data.condition)?;
    serialize_opt_attr(&mut t, "encoding", &data.encoding)?;
    serialize_opt_attr(&mut t, "format", &data.format)?;
    serialize_opt_attr(&mut t, "length", &data.length)?;
    serialize_opt_attr(&mut t, "src", &data.src)?;
    serialize_opt_attr(&mut t, "type", &data.type_)?;
    serialize_ttm_attributes(&mut t, &data.ttm)?;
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
pub(crate) fn serialize_chunk_element(
    chunk: &ChunkElement,
    w: &mut W,
    indent: usize,
    ns: &mut NamespaceMap<'_>,
) -> WriteOutcome {
    put_indent(w, indent)?;
    let mut t = BytesStart::new("chunk");
    serialize_opt_attr(&mut t, "xml:id", &chunk.xml_id)?;
    serialize_opt_attr(&mut t, "xml:base", &chunk.xml_base)?;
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
pub(crate) fn serialize_font_element(
    font: &FontElement,
    w: &mut W,
    indent: usize,
    ns: &mut NamespaceMap<'_>,
) -> WriteOutcome {
    put_indent(w, indent)?;
    let mut t = BytesStart::new("font");
    serialize_core_attributes(&mut t, &font.core)?;
    serialize_opt_attr(&mut t, "condition", &font.condition)?;
    serialize_opt_attr(&mut t, "family", &font.family)?;
    serialize_opt_attr(&mut t, "range", &font.range)?;
    serialize_opt_attr(&mut t, "style", &font.style_)?;
    serialize_opt_attr(&mut t, "src", &font.src)?;
    serialize_opt_attr(&mut t, "type", &font.type_)?;
    serialize_opt_attr(&mut t, "weight", &font.weight)?;
    serialize_ttm_attributes(&mut t, &font.ttm)?;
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
pub(crate) fn serialize_source_element(
    source: &SourceElement,
    w: &mut W,
    indent: usize,
    ns: &mut NamespaceMap<'_>,
) -> WriteOutcome {
    put_indent(w, indent)?;
    let mut t = BytesStart::new("source");
    serialize_core_attributes(&mut t, &source.core)?;
    serialize_opt_attr(&mut t, "condition", &source.condition)?;
    serialize_opt_attr(&mut t, "format", &source.format)?;
    serialize_opt_attr(&mut t, "src", &source.src)?;
    serialize_opt_attr(&mut t, "type", &source.type_)?;
    serialize_ttm_attributes(&mut t, &source.ttm)?;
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
pub(crate) fn serialize_metadata_child(
    child: &MetadataChild,
    w: &mut W,
    indent: usize,
    ns: &mut NamespaceMap<'_>,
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
                serialize_core_attributes(&mut t, &m.core)?;
                serialize_opt_attr(&mut t, "condition", &m.condition)?;
                serialize_ns_attrs(&mut t, &m.foreign_attributes, ns)?;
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
                serialize_core_attributes(&mut t, &a.core)?;
                serialize_opt_attr(&mut t, "condition", &a.condition)?;
                serialize_ns_attrs(&mut t, &a.foreign_attributes, ns)?;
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
                start_inline(w, t)?;
                put_text(w, &cs.text)?;
                end_inline_line(w, "ebuttm:conformsToStandard")?;
            }
            Frame::Node(MetadataChild::IttmAltText(alt), depth) => {
                put_indent(w, depth)?;
                let mut t = BytesStart::new("ittm:altText");
                serialize_core_attributes(&mut t, &alt.core)?;
                serialize_ns_attrs(&mut t, &alt.foreign_attributes, ns)?;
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
pub(crate) fn write_text_body(
    w: &mut W,
    t: BytesStart<'_>,
    text: &str,
    unknown_children: &[UnknownElement],
    name: &str,
    ns: &mut NamespaceMap<'_>,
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
pub(crate) fn finish_with_unknowns(
    w: &mut W,
    t: BytesStart<'_>,
    unknown_children: &[UnknownElement],
    indent: usize,
    name: &str,
    ns: &mut NamespaceMap<'_>,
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
pub(crate) fn serialize_ttm_text_like(
    tag: &str,
    elem: &TtmTextElement,
    w: &mut W,
    depth: usize,
    ns: &mut NamespaceMap<'_>,
) -> WriteOutcome {
    put_indent(w, depth)?;
    let mut t = BytesStart::new(tag);
    serialize_core_attributes(&mut t, &elem.core)?;
    serialize_opt_attr(&mut t, "condition", &elem.condition)?;
    serialize_ns_attrs(&mut t, &elem.foreign_attributes, ns)?;
    write_text_body(w, t, &elem.text, &elem.unknown_children, tag, ns)
}

/// Serialize `<ttm:name>` — TTML2 §14.1.7.
pub(crate) fn serialize_ttm_name(
    n: &TtmNameElement,
    w: &mut W,
    depth: usize,
    ns: &mut NamespaceMap<'_>,
) -> WriteOutcome {
    put_indent(w, depth)?;
    let mut t = BytesStart::new("ttm:name");
    serialize_opt_attr(&mut t, "type", &n.type_)?;
    serialize_core_attributes(&mut t, &n.core)?;
    serialize_opt_attr(&mut t, "condition", &n.condition)?;
    serialize_ns_attrs(&mut t, &n.foreign_attributes, ns)?;
    write_text_body(w, t, &n.text, &n.unknown_children, "ttm:name", ns)
}

/// Serialize `<ttm:item>` — TTML2 §14.1.6.
pub(crate) fn serialize_ttm_item(
    item: &TtmItemElement,
    w: &mut W,
    depth: usize,
    ns: &mut NamespaceMap<'_>,
) -> WriteOutcome {
    put_indent(w, depth)?;
    let mut t = BytesStart::new("ttm:item");
    serialize_opt_attr(&mut t, "name", &item.name)?;
    serialize_core_attributes(&mut t, &item.core)?;
    serialize_opt_attr(&mut t, "condition", &item.condition)?;
    serialize_ns_attrs(&mut t, &item.foreign_attributes, ns)?;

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
pub(crate) fn serialize_styling_element(
    styling: &StylingElement,
    w: &mut W,
    indent: usize,
    ns: &mut NamespaceMap<'_>,
) -> WriteOutcome {
    put_indent(w, indent)?;
    let mut t = BytesStart::new("styling");
    serialize_core_attributes(&mut t, &styling.core)?;
    serialize_ns_attrs(&mut t, &styling.foreign_attributes, ns)?;
    start_line(w, t)?;
    for init in &styling.initials {
        put_indent(w, indent + 1)?;
        let mut t = BytesStart::new("initial");
        serialize_core_attributes(&mut t, &init.core)?;
        serialize_opt_attr(&mut t, "condition", &init.condition)?;
        serialize_style_attrs(&init.style_attributes, &mut t)?;
        serialize_ns_attrs(&mut t, &init.foreign_attributes, ns)?;
        finish_with_unknowns(w, t, &init.unknown_children, indent + 1, "initial", ns)?;
    }
    for style in &styling.styles {
        put_indent(w, indent + 1)?;
        let mut t = BytesStart::new("style");
        serialize_core_attributes(&mut t, &style.core)?;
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
pub(crate) fn serialize_layout_element(
    layout: &LayoutElement,
    w: &mut W,
    indent: usize,
    ns: &mut NamespaceMap<'_>,
) -> WriteOutcome {
    put_indent(w, indent)?;
    let mut t = BytesStart::new("layout");
    serialize_core_attributes(&mut t, &layout.core)?;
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
pub(crate) fn serialize_region_element(
    region: &RegionElement,
    w: &mut W,
    indent: usize,
    ns: &mut NamespaceMap<'_>,
) -> WriteOutcome {
    put_indent(w, indent)?;
    let mut t = BytesStart::new("region");
    serialize_timing_attributes(&mut t, &region.timing)?;
    serialize_opt_attr(&mut t, "style", &region.style)?;
    serialize_opt_attr(&mut t, "animate", &region.animate)?;
    serialize_opt_attr(&mut t, "condition", &region.condition)?;
    serialize_ttm_attributes(&mut t, &region.ttm)?;
    serialize_style_attrs(&region.style_attributes, &mut t)?;
    serialize_core_attributes(&mut t, &region.core)?;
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
        serialize_core_attributes(&mut t, &style.core)?;
        serialize_opt_attr(&mut t, "condition", &style.condition)?;
        serialize_opt_attr(&mut t, "style", &style.style)?;
        serialize_style_attrs(&style.style_attributes, &mut t)?;
        serialize_ns_attrs(&mut t, &style.foreign_attributes, ns)?;
        finish_with_unknowns(w, t, &style.unknown_children, indent + 1, "style", ns)?;
    }
    for unknown in &region.unknown_children {
        serialize_unknown_element(unknown, w, indent + 1, ns)?;
    }
    end_line(w, indent, "region")
}

/// Serialize an animation child — TTML2 §13.1.3.
pub(crate) fn serialize_animation_child(
    anim: &AnimationChild,
    w: &mut W,
    indent: usize,
    ns: &mut NamespaceMap<'_>,
) -> WriteOutcome {
    match anim {
        AnimationChild::Set(set) => {
            put_indent(w, indent)?;
            let mut t = BytesStart::new("set");
            serialize_opt_attr(&mut t, "begin", &set.begin)?;
            serialize_opt_attr(&mut t, "dur", &set.dur)?;
            serialize_opt_attr(&mut t, "end", &set.end)?;
            serialize_opt_attr(&mut t, "fill", &set.fill)?;
            serialize_opt_attr(&mut t, "repeatCount", &set.repeat_count)?;
            serialize_opt_attr(&mut t, "condition", &set.condition)?;
            serialize_ttm_attributes(&mut t, &set.ttm)?;
            serialize_style_attrs(&set.style_attributes, &mut t)?;
            serialize_core_attributes(&mut t, &set.core)?;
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

/// `xml:id`, `xml:lang`, `xml:space`, `xml:base`.
pub(crate) fn serialize_core_attributes(
    t: &mut BytesStart<'_>,
    core: &CoreAttributes,
) -> WriteOutcome {
    serialize_opt_attr(t, "xml:id", &core.xml_id)?;
    serialize_opt_attr(t, "xml:lang", &core.xml_lang)?;
    serialize_xml_space(t, &core.xml_space)?;
    serialize_opt_attr(t, "xml:base", &core.xml_base)
}

/// `begin`, `dur`, `end`, `timeContainer` — TTML2 §12.2.
pub(crate) fn serialize_timing_attributes(
    t: &mut BytesStart<'_>,
    timing: &TimingAttributes,
) -> WriteOutcome {
    serialize_opt_attr(t, "begin", &timing.begin)?;
    serialize_opt_attr(t, "dur", &timing.dur)?;
    serialize_opt_attr(t, "end", &timing.end)?;
    serialize_opt_attr(t, "timeContainer", &timing.time_container)
}

/// `region`, `style`, `animate`, `condition`.
pub(crate) fn serialize_binding_attributes(
    t: &mut BytesStart<'_>,
    binding: &BindingAttributes,
) -> WriteOutcome {
    serialize_opt_attr(t, "region", &binding.region)?;
    serialize_opt_attr(t, "style", &binding.style)?;
    serialize_opt_attr(t, "animate", &binding.animate)?;
    serialize_opt_attr(t, "condition", &binding.condition)
}

/// `ttm:role`, `ttm:roleSource`.
pub(crate) fn serialize_ttm_attributes(
    t: &mut BytesStart<'_>,
    ttm: &TtmAttributes,
) -> WriteOutcome {
    serialize_opt_attr(t, "ttm:role", &ttm.role)?;
    serialize_opt_attr(t, "ttm:roleSource", &ttm.role_source)
}

/// Write an optional attribute, skipping an absent value; an empty one is kept.
pub(crate) fn serialize_opt_attr(
    t: &mut BytesStart<'_>,
    name: &str,
    value: &Option<String>,
) -> WriteOutcome {
    if let Some(v) = value {
        push_attr(t, name, v);
    }
    Ok(())
}

pub(crate) fn serialize_style_attrs(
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
