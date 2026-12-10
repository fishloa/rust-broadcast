use super::*;
use broadcast_common::xml_chars::XmlLimits;
use quick_xml::events::Event;

// ─── Namespace constants ───────────────────────────────────────────

/// TTML namespace: `http://www.w3.org/ns/ttml`
pub const NS_TT: &str = "http://www.w3.org/ns/ttml";
/// TT Parameter namespace: `http://www.w3.org/ns/ttml#parameter`
pub const NS_TTP: &str = "http://www.w3.org/ns/ttml#parameter";
/// TT Style namespace: `http://www.w3.org/ns/ttml#styling`
pub const NS_TTS: &str = "http://www.w3.org/ns/ttml#styling";
/// TT Audio Style namespace: `http://www.w3.org/ns/ttml#audio`
pub const NS_TTA: &str = "http://www.w3.org/ns/ttml#audio";
/// TT Metadata namespace: `http://www.w3.org/ns/ttml#metadata`
pub const NS_TTM: &str = "http://www.w3.org/ns/ttml#metadata";
/// TT Profile namespace: `http://www.w3.org/ns/ttml/profile/`
pub const NS_TT_PROFILE: &str = "http://www.w3.org/ns/ttml/profile/";
/// TT Feature namespace: `http://www.w3.org/ns/ttml/feature/`
pub const NS_TT_FEATURE: &str = "http://www.w3.org/ns/ttml/feature/";
/// TT Extension namespace: `http://www.w3.org/ns/ttml/extension/`
pub const NS_TT_EXTENSION: &str = "http://www.w3.org/ns/ttml/extension/";
/// TT Resource namespace: `http://www.w3.org/ns/ttml/resource/`
pub const NS_TT_RESOURCE: &str = "http://www.w3.org/ns/ttml/resource/";
/// IMSC Styling namespace: `http://www.w3.org/ns/ttml/profile/imsc1#styling`
pub const NS_ITTS: &str = "http://www.w3.org/ns/ttml/profile/imsc1#styling";
/// IMSC Parameter namespace: `http://www.w3.org/ns/ttml/profile/imsc1#parameter`
pub const NS_ITTP: &str = "http://www.w3.org/ns/ttml/profile/imsc1#parameter";
/// IMSC Metadata namespace: `http://www.w3.org/ns/ttml/profile/imsc1#metadata`
pub const NS_ITTM: &str = "http://www.w3.org/ns/ttml/profile/imsc1#metadata";
/// EBU-TT Styling namespace: `urn:ebu:tt:style`
pub const NS_EBUTTS: &str = "urn:ebu:tt:style";
/// EBU-TT Metadata namespace: `urn:ebu:tt:metadata`
pub const NS_EBUTTM: &str = "urn:ebu:tt:metadata";
/// SMPTE-TT Extension namespace: `http://www.smpte-ra.org/schemas/2052-1/2010/smpte-tt`
pub const NS_SMPTE: &str = "http://www.smpte-ra.org/schemas/2052-1/2010/smpte-tt";
/// XML namespace: `http://www.w3.org/XML/1998/namespace`
pub const NS_XML: &str = "http://www.w3.org/XML/1998/namespace";
/// The XML namespace-declaration prefix URI (XML Names 1.0). Reserving a
/// prefix or URI here in `add_scoped` is defensive: the XML reader never reports
/// `xmlns` itself as a namespace, but a struct-built `ForeignAttribute`
/// naming it must not corrupt the `<tt>` declarations (#1110/TT-W1).
pub const NS_XMLNS: &str = "http://www.w3.org/2000/xmlns/";
/// XLink namespace (the `image` element's `xlink:*` attributes — TTML2 §9.1.5).
pub const NS_XLINK: &str = "http://www.w3.org/1999/xlink";

/// Components of `ttp:frameRateMultiplier`'s `"<numerator> <denominator>"`
/// value (TTML2 §7.2.7).
const FRAME_RATE_MULTIPLIER_PARTS: usize = 2;

/// Nesting depth at which a metadata child's own children are scanned.
pub(super) const METADATA_CHILD_DEPTH: usize = 2;

/// Maximum depth of an [`UnknownElement`] subtree captured by the parser
/// (TTML2 §7.2 foreign content); the subtree shape is input-controlled, so
/// it is bounded at parse time just like span/metadata nesting.
pub(super) const MAX_UNKNOWN_DEPTH: usize = 64;

/// Prefix generated for a preserved namespace whose original `xmlns:`
/// prefix is already owned by a different URI (#1110/TT-W1).
pub(super) const FALLBACK_PREFIX: &str = "ttmfallback";

// ─── IMSC Profile Designators ──────────────────────────────────────

/// IMSC 1.1 Text Profile designator — IMSC 1.1 §8.1.
pub const IMSC11_TEXT_PROFILE: &str = "http://www.w3.org/ns/ttml/profile/imsc1.1/text";
/// IMSC 1.1 Image Profile designator — IMSC 1.1 §9.1.
pub const IMSC11_IMAGE_PROFILE: &str = "http://www.w3.org/ns/ttml/profile/imsc1.1/image";
/// IMSC 1.0/1.0.1 Text Profile designator.
pub const IMSC1_TEXT_PROFILE: &str = "http://www.w3.org/ns/ttml/profile/imsc1/text";
/// IMSC 1.0/1.0.1 Image Profile designator.
pub const IMSC1_IMAGE_PROFILE: &str = "http://www.w3.org/ns/ttml/profile/imsc1/image";

// ─── Document root ─────────────────────────────────────────────────

/// A parsed TTML document.
///
/// This is the top-level type. Create one with [`Document::parse_str`].
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Document {
    /// The root `<tt>` element.
    pub tt: TtElement,
    /// The XML declaration (`<?xml …?>`, XML 1.0 §2.8) read by
    /// [`Document::parse_str`]; `None` when the input had none. On
    /// serialization `None` (a hand-built document) emits the default
    /// `<?xml version="1.0" encoding="UTF-8"?>`.
    pub xml_declaration: Option<XmlDeclaration>,
}

/// Parsed XML declaration.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct XmlDeclaration {
    /// XML version, e.g. "1.0".
    pub version: String,
    /// The declared encoding, e.g. "UTF-8"; `None` when omitted. Output is
    /// always UTF-8 text, so serialization writes the stored encoding only
    /// when it is a UTF-8 spelling and `UTF-8` otherwise.
    pub encoding: Option<String>,
    /// `standalone="yes"`/`"no"` as `Some(true)`/`Some(false)`; `None` when
    /// omitted.
    pub standalone: Option<bool>,
}

/// XML 1.0 §2.8 `VersionNum ::= '1.' [0-9]+`.
pub(crate) fn is_version_num(v: &str) -> bool {
    v.strip_prefix("1.")
        .is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()))
}

/// XML 1.0 §4.3.3 `EncName ::= [A-Za-z] ([A-Za-z0-9._] | '-')*`.
pub(crate) fn is_enc_name(e: &str) -> bool {
    let mut it = e.bytes();
    it.next().is_some_and(|b| b.is_ascii_alphabetic())
        && it.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

impl XmlDeclaration {
    pub(crate) fn from_parts(
        version: String,
        encoding: Option<String>,
        standalone: Option<bool>,
    ) -> Self {
        XmlDeclaration {
            version,
            encoding,
            standalone,
        }
    }
}

impl Default for XmlDeclaration {
    /// `<?xml version="1.0" encoding="UTF-8"?>`.
    fn default() -> Self {
        XmlDeclaration {
            version: "1.0".into(),
            encoding: Some("UTF-8".into()),
            standalone: None,
        }
    }
}

impl Document {
    /// Create a new empty document for from-scratch construction.
    ///
    /// Use this to build TTML documents programmatically.
    /// Fields marked `#[non_exhaustive]` can be constructed using
    /// `..Default::default()` where `Default` is implemented.
    pub fn new() -> Self {
        Document {
            tt: TtElement::default(),
            xml_declaration: None,
        }
    }

    /// Parse a TTML document from an XML string under the caller's input
    /// bounds; a document past one fails with [`Error::TooLarge`].
    pub fn parse_str(xml: &str, limits: XmlLimits) -> Result<Self> {
        let mut pull = Pull::new(xml, limits)?;
        let root = pull.root()?;
        let xml_declaration = pull.take_declaration();
        match parse_document_root(&mut pull, &root) {
            Ok(tt) => {
                pull.finish()?;
                Ok(Document {
                    tt,
                    xml_declaration,
                })
            }
            Err(e) => {
                // A well-formedness error later in the document takes
                // precedence over the semantic error found first.
                pull.drain()?;
                Err(e)
            }
        }
    }

    /// Serialize this document to an XML string. Takes `&mut self` because
    /// the namespace collection pass normalizes preserved foreign bindings
    /// (an inner-scope `xmlns:` override moves to `<tt>`, and preserved items
    /// in its old scope are re-pointed at the winning URI) so the output
    /// re-parses with exactly the namespaces the original resolved to
    /// (#1110/TT-W1). The document remains parseable/serializable afterwards.
    ///
    /// # Errors
    /// [`WriteRefusal`] if the writer refuses an event: an attribute value
    /// that is not valid UTF-8 (a tree built through the struct API).
    pub fn to_xml(&mut self) -> core::result::Result<String, WriteRefusal> {
        let mut w = W::new();
        let default_decl = XmlDeclaration::default();
        let decl = self.xml_declaration.as_ref().unwrap_or(&default_decl);
        let encoding = decl.encoding.as_deref().map(|e| {
            if e.eq_ignore_ascii_case("utf-8") {
                e
            } else {
                "UTF-8"
            }
        });
        let standalone = decl.standalone.map(|s| if s { "yes" } else { "no" });
        // `BytesDecl::new` writes the strings unescaped, so a hand-built
        // version that is not a `VersionNum` would corrupt the declaration;
        // fall back to the default (a parsed one was validated at parse).
        let version = if is_version_num(&decl.version) {
            decl.version.as_str()
        } else {
            "1.0"
        };
        emit(
            &mut w,
            Event::Decl(BytesDecl::new(version, encoding, standalone)),
        )?;
        put_nl(&mut w)?;
        let mut ns = collect_namespaces(&mut self.tt);
        serialize_tt_element(&self.tt, &mut w, 0, &mut ns)?;
        let mut buf = String::from_utf8_lossy(&w.into_inner()).into_owned();
        // Ensure trailing newline
        if !buf.ends_with('\n') {
            buf.push('\n');
        }
        Ok(buf)
    }

    /// Get the effective time context from the root `<tt>` element's parameter attributes.
    pub fn time_context(&self) -> crate::time::TimeContext {
        self.tt.time_context()
    }
}

impl Default for Document {
    fn default() -> Self {
        Self::new()
    }
}

// ─── Element types ─────────────────────────────────────────────────

/// The root `<tt>` element — TTML2 §8.1.1.
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct TtElement {
    /// XML language, e.g. "en".
    pub xml_lang: Option<String>,
    /// XML id.
    pub xml_id: Option<String>,
    /// XML space: "default" or "preserve".
    pub xml_space: Option<XmlSpace>,
    /// `xml:base` — TTML2 §7.4.
    pub xml_base: Option<String>,
    /// `ttp:timeBase` — default "media".
    pub ttp_time_base: Option<String>,
    /// `ttp:frameRate` — default 30.
    pub ttp_frame_rate: Option<String>,
    /// `ttp:frameRateMultiplier` — default "1 1".
    pub ttp_frame_rate_multiplier: Option<String>,
    /// `ttp:tickRate` — default derived.
    pub ttp_tick_rate: Option<String>,
    /// `ttp:subFrameRate` — default 1.
    pub ttp_sub_frame_rate: Option<String>,
    /// `ttp:dropMode` — default "nonDrop".
    pub ttp_drop_mode: Option<String>,
    /// `ttp:markerMode` — default "discontinuous".
    pub ttp_marker_mode: Option<String>,
    /// `ttp:clockMode` — default "utc".
    pub ttp_clock_mode: Option<String>,
    /// `ttp:cellResolution` — default "32 15".
    pub ttp_cell_resolution: Option<String>,
    /// `ttp:pixelAspectRatio` — no default.
    pub ttp_pixel_aspect_ratio: Option<String>,
    /// `ttp:displayAspectRatio` — no default.
    pub ttp_display_aspect_ratio: Option<String>,
    /// `ttp:profile` attribute (the simple profile designator).
    pub ttp_profile: Option<String>,
    /// `ttp:contentProfiles` — space-separated designators or `all(...)`.
    pub ttp_content_profiles: Option<String>,
    /// `ttp:contentProfileCombination`.
    pub ttp_content_profile_combination: Option<String>,
    /// `ttp:processorProfiles`.
    pub ttp_processor_profiles: Option<String>,
    /// `ttp:processorProfileCombination`.
    pub ttp_processor_profile_combination: Option<String>,
    /// `ttp:inferProcessorProfileMethod`.
    pub ttp_infer_processor_profile_method: Option<String>,
    /// `ttp:inferProcessorProfileSource`.
    pub ttp_infer_processor_profile_source: Option<String>,
    /// `ttp:permitFeatureNarrowing`.
    pub ttp_permit_feature_narrowing: Option<String>,
    /// `ttp:permitFeatureWidening`.
    pub ttp_permit_feature_widening: Option<String>,
    /// `ttp:validation`.
    pub ttp_validation: Option<String>,
    /// `ttp:validationAction`.
    pub ttp_validation_action: Option<String>,
    /// `tts:extent` on the root element.
    pub tts_extent: Option<String>,
    /// `ittp:activeArea` — IMSC extension (IMSC 1.1 §7.8.5).
    pub ittp_active_area: Option<String>,
    /// `ittp:aspectRatio` — IMSC extension (deprecated, IMSC 1.1 §7.8.1).
    pub ittp_aspect_ratio: Option<String>,
    /// `ittp:progressivelyDecodable` — IMSC extension (IMSC 1.1 §7.8.2).
    pub ittp_progressively_decodable: Option<String>,
    /// Attributes in namespaces this crate does not model, preserved with
    /// their original `xmlns:` prefix bindings (TTML2 §7.2, #1110/TT-W1).
    pub foreign_attributes: Vec<ForeignAttribute>,
    /// Optional `<head>` child.
    pub head: Option<HeadElement>,
    /// Optional `<body>` child.
    pub body: Option<BodyElement>,
    /// Unmodeled child elements, in document order relative to each other (their
    /// position among the modeled/metadata/animation children is not tracked;
    /// TTML2 §7.2/§7.3,
    /// #1110/TT-W1).
    pub unknown_children: Vec<UnknownElement>,
    /// Vendor `xmlns:` declarations written on `<tt>` itself. The XML reader
    /// consumes every namespace declaration, so a vendor binding that only a
    /// descendant's foreign attribute uses would otherwise be lost; capturing
    /// it here lets the serializer re-declare it (TTML2 §7.2, #1110/TT-W1).
    /// Always set by `parse_str`.
    pub scoped_namespaces: Option<Vec<(String, String)>>,
}

impl TtElement {
    /// Derive the time context from this element's parameter attributes.
    pub fn time_context(&self) -> crate::time::TimeContext {
        use crate::time::{ClockMode, DEFAULT_FRAME_RATE, DropMode, MarkerMode, TimeBase};

        let time_base = match self.ttp_time_base.as_deref() {
            Some("smpte") => TimeBase::Smpte,
            Some("clock") => TimeBase::Clock,
            _ => TimeBase::Media,
        };

        let frame_rate: u32 = self
            .ttp_frame_rate
            .as_deref()
            .and_then(|s| s.parse().ok())
            .unwrap_or(DEFAULT_FRAME_RATE);

        let (frame_mult_num, frame_mult_den) = if let Some(s) = &self.ttp_frame_rate_multiplier {
            let parts: Vec<&str> = s.split_whitespace().collect();
            if parts.len() == FRAME_RATE_MULTIPLIER_PARTS {
                (parts[0].parse().unwrap_or(1), parts[1].parse().unwrap_or(1))
            } else {
                (1, 1)
            }
        } else {
            (1, 1)
        };

        let sub_frame_rate: u32 = self
            .ttp_sub_frame_rate
            .as_deref()
            .and_then(|s| s.parse().ok())
            .unwrap_or(1);

        // §7.2.11: default, if a frame rate IS SPECIFIED (`ttp:frameRate`
        // present — not merely defaulted to 30), is the *effective* frame
        // rate (`frame_rate * frameRateMultiplier`) times `subFrameRate`;
        // else 1 tick/second (#1108/TT-W4: this used to always multiply the
        // possibly-defaulted `frame_rate` by `sub_frame_rate`, giving 30
        // instead of 1 when no frame rate was specified at all, and via an
        // unchecked `u32` multiply that panics in debug / wraps in release
        // on a maliciously large `ttp:frameRate`/`ttp:subFrameRate`).
        let tick_rate: u32 = self
            .ttp_tick_rate
            .as_deref()
            .and_then(|s| s.parse().ok())
            .unwrap_or_else(|| {
                if self.ttp_frame_rate.is_none() {
                    return 1;
                }
                u64::from(frame_rate)
                    .saturating_mul(u64::from(frame_mult_num))
                    .checked_div(u64::from(frame_mult_den))
                    .unwrap_or(0)
                    .saturating_mul(u64::from(sub_frame_rate))
                    .min(u64::from(u32::MAX)) as u32
            });

        let drop_mode = match self.ttp_drop_mode.as_deref() {
            Some("dropNTSC") => DropMode::DropNtsc,
            Some("dropPAL") => DropMode::DropPal,
            _ => DropMode::NonDrop,
        };

        let marker_mode = match self.ttp_marker_mode.as_deref() {
            Some("continuous") => MarkerMode::Continuous,
            _ => MarkerMode::Discontinuous,
        };

        let clock_mode = match self.ttp_clock_mode.as_deref() {
            Some("local") => ClockMode::Local,
            Some("gps") => ClockMode::Gps,
            _ => ClockMode::Utc,
        };

        crate::time::TimeContext {
            time_base,
            frame_rate,
            frame_rate_multiplier_numerator: frame_mult_num,
            frame_rate_multiplier_denominator: frame_mult_den,
            sub_frame_rate,
            tick_rate,
            drop_mode,
            marker_mode,
            clock_mode,
        }
    }
}

/// `<head>` element — TTML2 §8.1.2.
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct HeadElement {
    /// XML id.
    pub xml_id: Option<String>,
    /// XML language.
    pub xml_lang: Option<String>,
    /// XML space.
    pub xml_space: Option<XmlSpace>,
    /// `xml:base` — TTML2 §7.4.
    pub xml_base: Option<String>,
    /// Attributes in namespaces this crate does not model, preserved with
    /// their original `xmlns:` prefix bindings (TTML2 §7.2, #1110/TT-W1).
    pub foreign_attributes: Vec<ForeignAttribute>,
    /// Metadata children.
    pub metadata: Vec<MetadataChild>,
    /// Styling section.
    pub styling: Option<StylingElement>,
    /// Layout section.
    pub layout: Option<LayoutElement>,
    /// `<resources>` container (TTML2 §9.1.6).
    pub resources: Option<ResourcesElement>,
    /// Unmodeled child elements, in document order relative to each other (their
    /// position among the modeled/metadata/animation children is not tracked;
    /// TTML2 §7.2/§7.3,
    /// #1110/TT-W1).
    pub unknown_children: Vec<UnknownElement>,
}

/// `<body>` element — TTML2 §8.1.3.
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct BodyElement {
    /// XML id.
    pub xml_id: Option<String>,
    /// XML language.
    pub xml_lang: Option<String>,
    /// XML space.
    pub xml_space: Option<XmlSpace>,
    /// `xml:base` — TTML2 §7.4.
    pub xml_base: Option<String>,
    /// `begin` time expression.
    pub begin: Option<String>,
    /// `dur` time expression.
    pub dur: Option<String>,
    /// `end` time expression.
    pub end: Option<String>,
    /// `timeContainer`: "par" or "seq".
    pub time_container: Option<String>,
    /// `region` binding.
    pub region: Option<String>,
    /// `style` IDREFS binding.
    pub style: Option<String>,
    /// `animate` IDREFS binding.
    pub animate: Option<String>,
    /// `condition` expression.
    pub condition: Option<String>,
    /// Style attributes on the body.
    pub style_attributes: StyleAttributes,
    /// Attributes in namespaces this crate does not model, preserved with
    /// their original `xmlns:` prefix bindings (TTML2 §7.2, #1110/TT-W1).
    pub foreign_attributes: Vec<ForeignAttribute>,
    /// Child `<div>` elements.
    pub divs: Vec<DivElement>,
    /// Metadata children.
    pub metadata: Vec<MetadataChild>,
    /// Animation children.
    pub animations: Vec<AnimationChild>,
    /// Unmodeled child elements, in document order relative to each other (their
    /// position among the modeled/metadata/animation children is not tracked;
    /// TTML2 §7.2/§7.3,
    /// #1110/TT-W1).
    pub unknown_children: Vec<UnknownElement>,
}

/// `<div>` element — TTML2 §8.1.4.
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct DivElement {
    /// XML id.
    pub xml_id: Option<String>,
    /// XML language.
    pub xml_lang: Option<String>,
    /// XML space.
    pub xml_space: Option<XmlSpace>,
    /// `xml:base` — TTML2 §7.4.
    pub xml_base: Option<String>,
    /// `begin` time expression.
    pub begin: Option<String>,
    /// `dur` time expression.
    pub dur: Option<String>,
    /// `end` time expression.
    pub end: Option<String>,
    /// `timeContainer`.
    pub time_container: Option<String>,
    /// `region` IDREF.
    pub region: Option<String>,
    /// `style` IDREFS.
    pub style: Option<String>,
    /// `animate` IDREFS.
    pub animate: Option<String>,
    /// `condition` expression.
    pub condition: Option<String>,
    /// Style attributes.
    pub style_attributes: StyleAttributes,
    /// Attributes in namespaces this crate does not model, preserved with
    /// their original `xmlns:` prefix bindings (TTML2 §7.2, #1110/TT-W1).
    pub foreign_attributes: Vec<ForeignAttribute>,
    /// SMPTE-TT `smpte:backgroundImage` attribute (IMSC 1.1 §9.4.5).
    pub smpte_background_image: Option<String>,
    /// Child `<audio>` elements (TTML2 §9.1.1, Embedded.class).
    pub audio: Vec<AudioElement>,
    /// Child `<p>` elements.
    pub paragraphs: Vec<PElement>,
    /// Child `<image>` elements.
    pub images: Vec<ImageElement>,
    /// Metadata children.
    pub metadata: Vec<MetadataChild>,
    /// Animation children.
    pub animations: Vec<AnimationChild>,
    /// Unmodeled child elements, in document order relative to each other (their
    /// position among the modeled/metadata/animation children is not tracked;
    /// TTML2 §7.2/§7.3,
    /// #1110/TT-W1).
    pub unknown_children: Vec<UnknownElement>,
}

/// `<p>` element — TTML2 §8.1.5.
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct PElement {
    /// XML id.
    pub xml_id: Option<String>,
    /// XML language.
    pub xml_lang: Option<String>,
    /// XML space.
    pub xml_space: Option<XmlSpace>,
    /// `xml:base` — TTML2 §7.4.
    pub xml_base: Option<String>,
    /// `begin` time expression.
    pub begin: Option<String>,
    /// `dur` time expression.
    pub dur: Option<String>,
    /// `end` time expression.
    pub end: Option<String>,
    /// `timeContainer`.
    pub time_container: Option<String>,
    /// `region` IDREF.
    pub region: Option<String>,
    /// `style` IDREFS.
    pub style: Option<String>,
    /// `animate` IDREFS.
    pub animate: Option<String>,
    /// `condition` expression.
    pub condition: Option<String>,
    /// Style attributes.
    pub style_attributes: StyleAttributes,
    /// Attributes in namespaces this crate does not model, preserved with
    /// their original `xmlns:` prefix bindings (TTML2 §7.2, #1110/TT-W1).
    pub foreign_attributes: Vec<ForeignAttribute>,
    /// Child content: text nodes, `<span>`, `<br>`, `<image>`, `<audio>`
    /// (Embedded.class is legal in `<p>` per TTML2 §8.1.5).
    pub content: Vec<InlineContent>,
    /// Metadata children.
    pub metadata: Vec<MetadataChild>,
    /// Animation children.
    pub animations: Vec<AnimationChild>,
    /// Unmodeled child elements, in document order relative to each other (their
    /// position among the modeled/metadata/animation children is not tracked;
    /// TTML2 §7.2/§7.3,
    /// #1110/TT-W1).
    pub unknown_children: Vec<UnknownElement>,
}

/// `<span>` element — TTML2 §8.1.6.
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct SpanElement {
    /// XML id.
    pub xml_id: Option<String>,
    /// XML language.
    pub xml_lang: Option<String>,
    /// XML space.
    pub xml_space: Option<XmlSpace>,
    /// `xml:base` — TTML2 §7.4.
    pub xml_base: Option<String>,
    /// `begin` time expression.
    pub begin: Option<String>,
    /// `dur` time expression.
    pub dur: Option<String>,
    /// `end` time expression.
    pub end: Option<String>,
    /// `timeContainer`.
    pub time_container: Option<String>,
    /// `region` IDREF.
    pub region: Option<String>,
    /// `style` IDREFS.
    pub style: Option<String>,
    /// `animate` IDREFS.
    pub animate: Option<String>,
    /// `condition` expression.
    pub condition: Option<String>,
    /// Style attributes.
    pub style_attributes: StyleAttributes,
    /// Attributes in namespaces this crate does not model, preserved with
    /// their original `xmlns:` prefix bindings (TTML2 §7.2, #1110/TT-W1).
    pub foreign_attributes: Vec<ForeignAttribute>,
    /// Child content: text nodes, nested `<span>`, `<br>`, `<image>`, `<audio>`
    /// (TTML2 §8.1.6 allows Embedded.class in `<span>` too).
    pub content: Vec<InlineContent>,
    /// Metadata children.
    pub metadata: Vec<MetadataChild>,
    /// Animation children.
    pub animations: Vec<AnimationChild>,
    /// Unmodeled child elements, in document order relative to each other (their
    /// position among the modeled/metadata/animation children is not tracked;
    /// TTML2 §7.2/§7.3,
    /// #1110/TT-W1).
    pub unknown_children: Vec<UnknownElement>,
}

/// `<br>` element — TTML2 §8.1.7.
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct BrElement {
    /// XML id.
    pub xml_id: Option<String>,
    /// XML language.
    pub xml_lang: Option<String>,
    /// XML space.
    pub xml_space: Option<XmlSpace>,
    /// `xml:base` — TTML2 §7.4.
    pub xml_base: Option<String>,
    /// `style` IDREFS.
    pub style: Option<String>,
    /// `condition` expression.
    pub condition: Option<String>,
    /// `ttm:role` — TTML2 §14.6.1 (§8.1.7 allows TT Metadata Namespace attributes).
    pub ttm_role: Option<String>,
    /// `ttm:roleSource` — TTML2 §14.6.2.
    pub ttm_role_source: Option<String>,
    /// Style attributes.
    pub style_attributes: StyleAttributes,
    /// Attributes in namespaces this crate does not model, preserved with
    /// their original `xmlns:` prefix bindings (TTML2 §7.2, #1110/TT-W1).
    pub foreign_attributes: Vec<ForeignAttribute>,
}

/// `<set>` element — TTML2 §13.1.3.
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct SetElement {
    /// XML id.
    pub xml_id: Option<String>,
    /// XML language.
    pub xml_lang: Option<String>,
    /// XML space.
    pub xml_space: Option<XmlSpace>,
    /// `xml:base` — TTML2 §7.4.
    pub xml_base: Option<String>,
    /// `begin` time expression.
    pub begin: Option<String>,
    /// `dur` time expression.
    pub dur: Option<String>,
    /// `end` time expression.
    pub end: Option<String>,
    /// `fill` value.
    pub fill: Option<String>,
    /// `repeatCount` value.
    pub repeat_count: Option<String>,
    /// `condition` expression.
    pub condition: Option<String>,
    /// `ttm:role` — TTML2 §14.6.1.
    pub ttm_role: Option<String>,
    /// `ttm:roleSource` — TTML2 §14.6.2.
    pub ttm_role_source: Option<String>,
    /// Style attributes.
    pub style_attributes: StyleAttributes,
    /// Attributes in namespaces this crate does not model, preserved with
    /// their original `xmlns:` prefix bindings (TTML2 §7.2, #1110/TT-W1).
    pub foreign_attributes: Vec<ForeignAttribute>,
    /// Child `<metadata>` elements (TTML2 §13.1.3 content model).
    pub metadata: Vec<MetadataChild>,
    /// Unmodeled child elements, in document order relative to each other (their
    /// position among the modeled/metadata/animation children is not tracked;
    /// TTML2 §7.2/§7.3,
    /// #1110/TT-W1).
    pub unknown_children: Vec<UnknownElement>,
}

/// An `<image>` element — TTML2 §9.1.5 / IMSC 1.1 §9.4.4.
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct ImageElement {
    /// XML id.
    pub xml_id: Option<String>,
    /// XML language.
    pub xml_lang: Option<String>,
    /// XML space.
    pub xml_space: Option<XmlSpace>,
    /// `xml:base` — TTML2 §7.4.
    pub xml_base: Option<String>,
    /// `begin` time expression.
    pub begin: Option<String>,
    /// `dur` time expression.
    pub dur: Option<String>,
    /// `end` time expression.
    pub end: Option<String>,
    /// `timeContainer`.
    pub time_container: Option<String>,
    /// `region` IDREF.
    pub region: Option<String>,
    /// `style` IDREFS.
    pub style: Option<String>,
    /// `animate` IDREFS.
    pub animate: Option<String>,
    /// `condition` expression.
    pub condition: Option<String>,
    /// `ttm:role` — TTML2 §14.6.1 (§9.1.5 allows TT Metadata Namespace attributes).
    pub ttm_role: Option<String>,
    /// `ttm:roleSource` — TTML2 §14.6.2.
    pub ttm_role_source: Option<String>,
    /// `src` URI.
    pub src: Option<String>,
    /// `type` MIME type.
    pub type_: Option<String>,
    /// `tts:extent` on the image.
    pub tts_extent: Option<String>,
    /// `xlink:href` (TTML2 §9.1.5).
    pub xlink_href: Option<String>,
    /// `xlink:role` (TTML2 §9.1.5).
    pub xlink_role: Option<String>,
    /// `xlink:arcrole` (TTML2 §9.1.5).
    pub xlink_arcrole: Option<String>,
    /// `xlink:title` (TTML2 §9.1.5).
    pub xlink_title: Option<String>,
    /// `xlink:show` (TTML2 §9.1.5, default "new").
    pub xlink_show: Option<String>,
    /// Other style attributes.
    pub style_attributes: StyleAttributes,
    /// Attributes in namespaces this crate does not model, preserved with
    /// their original `xmlns:` prefix bindings (TTML2 §7.2, #1110/TT-W1).
    pub foreign_attributes: Vec<ForeignAttribute>,
    /// Metadata children.
    pub metadata: Vec<MetadataChild>,
    /// Child `<set>` animation elements (§9.1.5 content model).
    pub animations: Vec<AnimationChild>,
    /// Child `<source>` elements (TTML2 §9.1.7).
    pub sources: Vec<SourceElement>,
    /// Unmodeled child elements, in document order relative to each other (their
    /// position among the modeled/metadata/animation children is not tracked;
    /// TTML2 §7.2/§7.3,
    /// #1110/TT-W1).
    pub unknown_children: Vec<UnknownElement>,
}

/// Inline content within `<p>` and `<span>`.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum InlineContent {
    /// A text node (character data).
    Text(String),
    /// A `<span>` element.
    Span(Box<SpanElement>),
    /// A `<br>` element.
    Br(Box<BrElement>),
    /// An `<image>` element (Embedded.class — TTML2 §9.1.5, legal in `<p>`/`<span>`).
    Image(Box<ImageElement>),
    /// An `<audio>` element (Embedded.class — TTML2 §9.1.1, legal in `<p>`/`<span>`).
    Audio(Box<AudioElement>),
    /// An unmodeled child element (foreign namespace, or a TT-namespace
    /// element the crate does not model), kept at its original position among
    /// the surrounding text and spans (TTML2 §7.2/§7.3, #1110/TT-W1/TT-W2).
    Unknown(Box<UnknownElement>),
}

/// Animation children (in body, div, p, span, region).
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum AnimationChild {
    /// A `<set>` element.
    Set(SetElement),
}

/// Metadata children.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum MetadataChild {
    /// A generic `<metadata>` element.
    Metadata(MetadataElement),
    /// `<ttm:title>` — TTML2 §14.1.8.
    TtmTitle(TtmTextElement),
    /// `<ttm:desc>` — TTML2 §14.1.5.
    TtmDesc(TtmTextElement),
    /// `<ttm:copyright>` — TTML2 §14.1.4.
    TtmCopyright(TtmTextElement),
    /// `<ttm:agent>` — TTML2 §14.1.3.
    TtmAgent(TtmAgentElement),
    /// `<ttm:item>` — TTML2 §14.1.6.
    TtmItem(TtmItemElement),
    /// `<ttm:name>` — TTML2 §14.1.7.
    TtmName(TtmNameElement),
    /// `<ebuttm:documentMetadata>` — EBU-TT-M container.
    EbuttmDocumentMetadata(EbuttmElement),
    /// `<ebuttm:conformsToStandard>` — EBU-TT-M profile signal.
    EbuttmConformsToStandard(EbuttmTextElement),
    /// `<ittm:altText>` — IMSC 1.1 §7.8.4.
    IttmAltText(IttmAltTextElement),
    /// An unmodeled metadata-namespace element, preserved losslessly
    /// (TTML2 §7.2, #1110/TT-W1).
    Unknown(UnknownElement),
}

/// A `<metadata>` element — TTML2 §14.1.1.
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct MetadataElement {
    /// XML id.
    pub xml_id: Option<String>,
    /// XML language.
    pub xml_lang: Option<String>,
    /// XML space.
    pub xml_space: Option<XmlSpace>,
    /// `xml:base` — TTML2 §7.4.
    pub xml_base: Option<String>,
    /// `condition` expression.
    pub condition: Option<String>,
    /// Attributes in namespaces this crate does not model, preserved with
    /// their original `xmlns:` prefix bindings (TTML2 §7.2, #1110/TT-W1).
    pub foreign_attributes: Vec<ForeignAttribute>,
    /// Child metadata items.
    pub children: Vec<MetadataChild>,
    /// Unmodeled child elements, in document order relative to each other (their
    /// position among the modeled/metadata/animation children is not tracked;
    /// TTML2 §7.2/§7.3,
    /// #1110/TT-W1).
    pub unknown_children: Vec<UnknownElement>,
    /// `xmlns:` declarations scoped to this element; re-emitted on `<tt>`
    /// (TTML2 §7.2, #1110/TT-W1). Always set by `parse_str`.
    pub scoped_namespaces: Option<Vec<(String, String)>>,
}

// Iterative `Drop` for the self-recursive element types (#1146). The
// compiler-generated drop glue recurses once per nesting level, so a tree
// built through the struct API (parsing caps depth at the caller's `XmlLimits::max_depth`)
// with tens of thousands of levels would overflow the stack when dropped.
// Each impl moves the same-type grandchildren onto an explicit work stack,
// so every node is dropped with an already-empty child list.

impl Drop for SpanElement {
    fn drop(&mut self) {
        if !self
            .content
            .iter()
            .any(|c| matches!(c, InlineContent::Span(_)))
        {
            return;
        }
        let mut stack: Vec<InlineContent> = core::mem::take(&mut self.content);
        while let Some(node) = stack.pop() {
            if let InlineContent::Span(mut span) = node {
                stack.append(&mut span.content);
            }
        }
    }
}

/// Move the nested metadata children of `child` (if any) onto `stack`.
fn drain_metadata_children(child: &mut MetadataChild, stack: &mut Vec<MetadataChild>) {
    match child {
        MetadataChild::Metadata(m) => stack.append(&mut m.children),
        MetadataChild::EbuttmDocumentMetadata(e) => stack.append(&mut e.children),
        _ => {}
    }
}

fn drop_metadata_children(children: &mut Vec<MetadataChild>) {
    if !children.iter().any(|c| {
        matches!(
            c,
            MetadataChild::Metadata(_) | MetadataChild::EbuttmDocumentMetadata(_)
        )
    }) {
        return;
    }
    let mut stack: Vec<MetadataChild> = core::mem::take(children);
    while let Some(mut node) = stack.pop() {
        drain_metadata_children(&mut node, &mut stack);
    }
}

impl Drop for MetadataElement {
    fn drop(&mut self) {
        drop_metadata_children(&mut self.children);
    }
}

impl Drop for EbuttmElement {
    fn drop(&mut self) {
        drop_metadata_children(&mut self.children);
    }
}

/// A text-only metadata element (`ttm:title`, `ttm:desc`, `ttm:copyright`).
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct TtmTextElement {
    /// XML id.
    pub xml_id: Option<String>,
    /// XML language.
    pub xml_lang: Option<String>,
    /// XML space.
    pub xml_space: Option<XmlSpace>,
    /// `xml:base` — TTML2 §7.4.
    pub xml_base: Option<String>,
    /// `condition` expression.
    pub condition: Option<String>,
    /// Text content.
    pub text: String,
    /// Attributes in namespaces this crate does not model, preserved with
    /// their original `xmlns:` prefix bindings (TTML2 §7.2, #1110/TT-W1).
    pub foreign_attributes: Vec<ForeignAttribute>,
    /// Unmodeled child elements, in document order relative to each other (their
    /// position among the modeled/metadata/animation children is not tracked;
    /// TTML2 §7.2/§7.3,
    /// #1110/TT-W1).
    pub unknown_children: Vec<UnknownElement>,
    /// `xmlns:` declarations scoped to this element; re-emitted on `<tt>`
    /// (TTML2 §7.2, #1110/TT-W1). Always set by `parse_str`.
    pub scoped_namespaces: Option<Vec<(String, String)>>,
}

/// `<ttm:agent>` — TTML2 §14.1.3.
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct TtmAgentElement {
    /// XML id.
    pub xml_id: Option<String>,
    /// XML language.
    pub xml_lang: Option<String>,
    /// XML space.
    pub xml_space: Option<XmlSpace>,
    /// `xml:base` — TTML2 §7.4.
    pub xml_base: Option<String>,
    /// `condition`.
    pub condition: Option<String>,
    /// `type`: person, character, group, organization, other.
    pub type_: Option<String>,
    /// Child `<ttm:name>` elements.
    pub names: Vec<TtmNameElement>,
    /// Attributes in namespaces this crate does not model, preserved with
    /// their original `xmlns:` prefix bindings (TTML2 §7.2, #1110/TT-W1).
    pub foreign_attributes: Vec<ForeignAttribute>,
    /// Unmodeled child elements, in document order relative to each other (their
    /// position among the modeled/metadata/animation children is not tracked;
    /// TTML2 §7.2/§7.3,
    /// #1110/TT-W1).
    pub unknown_children: Vec<UnknownElement>,
    /// `xmlns:` declarations scoped to this element; re-emitted on `<tt>`
    /// (TTML2 §7.2, #1110/TT-W1). Always set by `parse_str`.
    pub scoped_namespaces: Option<Vec<(String, String)>>,
}

/// `<ttm:name>` — TTML2 §14.1.7.
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct TtmNameElement {
    /// XML id.
    pub xml_id: Option<String>,
    /// XML language.
    pub xml_lang: Option<String>,
    /// XML space.
    pub xml_space: Option<XmlSpace>,
    /// `xml:base` — TTML2 §7.4.
    pub xml_base: Option<String>,
    /// `condition`.
    pub condition: Option<String>,
    /// `type`: full, family, given, alias, other.
    pub type_: Option<String>,
    /// Text content.
    pub text: String,
    /// Attributes in namespaces this crate does not model, preserved with
    /// their original `xmlns:` prefix bindings (TTML2 §7.2, #1110/TT-W1).
    pub foreign_attributes: Vec<ForeignAttribute>,
    /// Unmodeled child elements, in document order relative to each other (their
    /// position among the modeled/metadata/animation children is not tracked;
    /// TTML2 §7.2/§7.3,
    /// #1110/TT-W1).
    pub unknown_children: Vec<UnknownElement>,
    /// `xmlns:` declarations scoped to this element; re-emitted on `<tt>`
    /// (TTML2 §7.2, #1110/TT-W1). Always set by `parse_str`.
    pub scoped_namespaces: Option<Vec<(String, String)>>,
}

/// `<ttm:item>` — TTML2 §14.1.6.
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct TtmItemElement {
    /// XML id.
    pub xml_id: Option<String>,
    /// XML language.
    pub xml_lang: Option<String>,
    /// XML space.
    pub xml_space: Option<XmlSpace>,
    /// `xml:base` — TTML2 §7.4.
    pub xml_base: Option<String>,
    /// `condition`.
    pub condition: Option<String>,
    /// `name` — either a named-item or QName.
    pub name: Option<String>,
    /// Text content.
    pub text: Option<String>,
    /// Nested `<ttm:item>` elements.
    pub items: Vec<TtmItemElement>,
    /// Attributes in namespaces this crate does not model, preserved with
    /// their original `xmlns:` prefix bindings (TTML2 §7.2, #1110/TT-W1).
    pub foreign_attributes: Vec<ForeignAttribute>,
    /// Unmodeled child elements, in document order relative to each other (their
    /// position among the modeled/metadata/animation children is not tracked;
    /// TTML2 §7.2/§7.3,
    /// #1110/TT-W1).
    pub unknown_children: Vec<UnknownElement>,
    /// `xmlns:` declarations scoped to this element; re-emitted on `<tt>`
    /// (TTML2 §7.2, #1110/TT-W1). Always set by `parse_str`.
    pub scoped_namespaces: Option<Vec<(String, String)>>,
}

/// Generic EBU-TT-M element (like `<ebuttm:documentMetadata>`).
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct EbuttmElement {
    /// Attributes in namespaces this crate does not model, preserved with
    /// their original `xmlns:` prefix bindings (TTML2 §7.2, #1110/TT-W1).
    pub foreign_attributes: Vec<ForeignAttribute>,
    /// Children within the EBU-TT-M element.
    pub children: Vec<MetadataChild>,
    /// Unmodeled child elements, in document order relative to each other (their
    /// position among the modeled/metadata/animation children is not tracked;
    /// TTML2 §7.2/§7.3,
    /// #1110/TT-W1).
    pub unknown_children: Vec<UnknownElement>,
    /// `xmlns:` declarations scoped to this element; re-emitted on `<tt>`
    /// (TTML2 §7.2, #1110/TT-W1). Always set by `parse_str`.
    pub scoped_namespaces: Option<Vec<(String, String)>>,
}

/// Text-only EBU-TT-M element (like `<ebuttm:conformsToStandard>`).
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct EbuttmTextElement {
    /// Attributes in namespaces this crate does not model, preserved with
    /// their original `xmlns:` prefix bindings (TTML2 §7.2, #1110/TT-W1).
    pub foreign_attributes: Vec<ForeignAttribute>,
    /// Text content.
    pub text: String,
    /// `xmlns:` declarations scoped to this element; re-emitted on `<tt>`
    /// (TTML2 §7.2, #1110/TT-W1). Always set by `parse_str`.
    pub scoped_namespaces: Option<Vec<(String, String)>>,
}

/// `<ittm:altText>` — IMSC 1.1 §7.8.4.
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct IttmAltTextElement {
    /// XML id.
    pub xml_id: Option<String>,
    /// XML language.
    pub xml_lang: Option<String>,
    /// XML space.
    pub xml_space: Option<XmlSpace>,
    /// `xml:base` — TTML2 §7.4.
    pub xml_base: Option<String>,
    /// Attributes in namespaces this crate does not model, preserved with
    /// their original `xmlns:` prefix bindings (TTML2 §7.2, #1110/TT-W1).
    pub foreign_attributes: Vec<ForeignAttribute>,
    /// Unmodeled child elements, in document order relative to each other (their
    /// position among the modeled/metadata/animation children is not tracked;
    /// TTML2 §7.2/§7.3,
    /// #1110/TT-W1).
    pub unknown_children: Vec<UnknownElement>,
    /// Text content.
    pub text: String,
    /// `xmlns:` declarations scoped to this element; re-emitted on `<tt>`
    /// (TTML2 §7.2, #1110/TT-W1). Always set by `parse_str`.
    pub scoped_namespaces: Option<Vec<(String, String)>>,
}

// ─── Layout elements ───────────────────────────────────────────────

/// `<layout>` container — TTML2 §11.1.1.
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct LayoutElement {
    /// XML id.
    pub xml_id: Option<String>,
    /// XML language.
    pub xml_lang: Option<String>,
    /// XML space.
    pub xml_space: Option<XmlSpace>,
    /// `xml:base` — TTML2 §7.4.
    pub xml_base: Option<String>,
    /// Attributes in namespaces this crate does not model, preserved with
    /// their original `xmlns:` prefix bindings (TTML2 §7.2, #1110/TT-W1).
    pub foreign_attributes: Vec<ForeignAttribute>,
    /// Unmodeled child elements, in document order relative to each other (their
    /// position among the modeled/metadata/animation children is not tracked;
    /// TTML2 §7.2/§7.3,
    /// #1110/TT-W1).
    pub unknown_children: Vec<UnknownElement>,
    /// Child `<region>` elements.
    pub regions: Vec<RegionElement>,
}

/// `<region>` element — TTML2 §11.1.2.
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct RegionElement {
    /// XML id (required for referential binding).
    pub xml_id: Option<String>,
    /// XML language.
    pub xml_lang: Option<String>,
    /// XML space.
    pub xml_space: Option<XmlSpace>,
    /// `xml:base` — TTML2 §7.4.
    pub xml_base: Option<String>,
    /// `begin` time expression.
    pub begin: Option<String>,
    /// `dur` time expression.
    pub dur: Option<String>,
    /// `end` time expression.
    pub end: Option<String>,
    /// `timeContainer`.
    pub time_container: Option<String>,
    /// `style` IDREFS.
    pub style: Option<String>,
    /// `animate` IDREFS.
    pub animate: Option<String>,
    /// `condition` expression.
    pub condition: Option<String>,
    /// `ttm:role` — TTML2 §14.6.1.
    pub ttm_role: Option<String>,
    /// `ttm:roleSource` — TTML2 §14.6.2.
    pub ttm_role_source: Option<String>,
    /// Style attributes on the region.
    pub style_attributes: StyleAttributes,
    /// Attributes in namespaces this crate does not model, preserved with
    /// their original `xmlns:` prefix bindings (TTML2 §7.2, #1110/TT-W1).
    pub foreign_attributes: Vec<ForeignAttribute>,
    /// Child `<metadata>` elements (§11.1.2 content model).
    pub metadata: Vec<MetadataChild>,
    /// Child `<set>` animation elements (§11.1.2 content model).
    pub animations: Vec<AnimationChild>,
    /// Child `<style>` elements (§11.1.2 content model).
    pub styles: Vec<StyleElement>,
    /// Unmodeled child elements, in document order relative to each other (their
    /// position among the modeled/metadata/animation children is not tracked;
    /// TTML2 §7.2/§7.3,
    /// #1110/TT-W1).
    pub unknown_children: Vec<UnknownElement>,
}

// ─── Styling elements ──────────────────────────────────────────────

/// `<styling>` container — TTML2 §10.1.3.
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct StylingElement {
    /// XML id.
    pub xml_id: Option<String>,
    /// XML language.
    pub xml_lang: Option<String>,
    /// XML space.
    pub xml_space: Option<XmlSpace>,
    /// `xml:base` — TTML2 §7.4.
    pub xml_base: Option<String>,
    /// `<initial>` elements.
    pub initials: Vec<InitialElement>,
    /// `<style>` elements.
    pub styles: Vec<StyleElement>,
    /// Attributes in namespaces this crate does not model, preserved with
    /// their original `xmlns:` prefix bindings (TTML2 §7.2, #1110/TT-W1).
    pub foreign_attributes: Vec<ForeignAttribute>,
    /// Unmodeled child elements, in document order relative to each other (their
    /// position among the modeled/metadata/animation children is not tracked;
    /// TTML2 §7.2/§7.3,
    /// #1110/TT-W1).
    pub unknown_children: Vec<UnknownElement>,
}

/// `<initial>` element — TTML2 §10.1.1.
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct InitialElement {
    /// XML id.
    pub xml_id: Option<String>,
    /// XML language.
    pub xml_lang: Option<String>,
    /// XML space.
    pub xml_space: Option<XmlSpace>,
    /// `xml:base` — TTML2 §7.4.
    pub xml_base: Option<String>,
    /// `condition`.
    pub condition: Option<String>,
    /// Style attributes.
    pub style_attributes: StyleAttributes,
    /// Attributes in namespaces this crate does not model, preserved with
    /// their original `xmlns:` prefix bindings (TTML2 §7.2, #1110/TT-W1).
    pub foreign_attributes: Vec<ForeignAttribute>,
    /// Unmodeled child elements, in document order relative to each other (their
    /// position among the modeled/metadata/animation children is not tracked;
    /// TTML2 §7.2/§7.3,
    /// #1110/TT-W1).
    pub unknown_children: Vec<UnknownElement>,
}

/// `<style>` element — TTML2 §10.1.2.
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct StyleElement {
    /// XML id (required for referential binding).
    pub xml_id: Option<String>,
    /// XML language.
    pub xml_lang: Option<String>,
    /// XML space.
    pub xml_space: Option<XmlSpace>,
    /// `xml:base` — TTML2 §7.4.
    pub xml_base: Option<String>,
    /// `condition`.
    pub condition: Option<String>,
    /// `style` (IDREFS, for chaining).
    pub style: Option<String>,
    /// Style attributes.
    pub style_attributes: StyleAttributes,
    /// Attributes in namespaces this crate does not model, preserved with
    /// their original `xmlns:` prefix bindings (TTML2 §7.2, #1110/TT-W1).
    pub foreign_attributes: Vec<ForeignAttribute>,
    /// Unmodeled child elements, in document order relative to each other (their
    /// position among the modeled/metadata/animation children is not tracked;
    /// TTML2 §7.2/§7.3,
    /// #1110/TT-W1).
    pub unknown_children: Vec<UnknownElement>,
}

// ─── Style attributes ──────────────────────────────────────────────

/// All 52 TTML2 style properties (and IMSC extensions) collected in one struct.
///
/// Each field is `Option<String>` — `None` means not specified. Style property
/// names follow `ttml2-syntax.md` §3.5 (56 properties + IMSC extensions).
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct StyleAttributes {
    /// `tts:backgroundColor` — TTML2 §10.2.4.
    pub tts_background_color: Option<String>,
    /// `tts:backgroundClip` — TTML2 §10.2.2.
    pub tts_background_clip: Option<String>,
    /// `tts:backgroundExtent` — TTML2 §10.2.5.
    pub tts_background_extent: Option<String>,
    /// `tts:backgroundImage` — TTML2 §10.2.6.
    pub tts_background_image: Option<String>,
    /// `tts:backgroundOrigin` — TTML2 §10.2.7.
    pub tts_background_origin: Option<String>,
    /// `tts:backgroundPosition` — TTML2 §10.2.8.
    pub tts_background_position: Option<String>,
    /// `tts:backgroundRepeat` — TTML2 §10.2.9.
    pub tts_background_repeat: Option<String>,
    /// `tts:border` — TTML2 §10.2.10.
    pub tts_border: Option<String>,
    /// `tts:bpd` — TTML2 §10.2.11.
    pub tts_bpd: Option<String>,
    /// `tts:color` — TTML2 §10.2.12.
    pub tts_color: Option<String>,
    /// `tts:direction` — TTML2 §10.2.13.
    pub tts_direction: Option<String>,
    /// `tts:disparity` — TTML2 §10.2.14.
    pub tts_disparity: Option<String>,
    /// `tts:display` — TTML2 §10.2.15.
    pub tts_display: Option<String>,
    /// `tts:displayAlign` — TTML2 §10.2.16.
    pub tts_display_align: Option<String>,
    /// `tts:extent` — TTML2 §10.2.17.
    pub tts_extent: Option<String>,
    /// `tts:fontFamily` — TTML2 §10.2.18.
    pub tts_font_family: Option<String>,
    /// `tts:fontKerning` — TTML2 §10.2.19.
    pub tts_font_kerning: Option<String>,
    /// `tts:fontSelectionStrategy` — TTML2 §10.2.20.
    pub tts_font_selection_strategy: Option<String>,
    /// `tts:fontShear` — TTML2 §10.2.21.
    pub tts_font_shear: Option<String>,
    /// `tts:fontSize` — TTML2 §10.2.22.
    pub tts_font_size: Option<String>,
    /// `tts:fontStyle` — TTML2 §10.2.23.
    pub tts_font_style: Option<String>,
    /// `tts:fontVariant` — TTML2 §10.2.24.
    pub tts_font_variant: Option<String>,
    /// `tts:fontWeight` — TTML2 §10.2.25.
    pub tts_font_weight: Option<String>,
    /// `tts:ipd` — TTML2 §10.2.26.
    pub tts_ipd: Option<String>,
    /// `tts:letterSpacing` — TTML2 §10.2.27.
    pub tts_letter_spacing: Option<String>,
    /// `tts:lineHeight` — TTML2 §10.2.28.
    pub tts_line_height: Option<String>,
    /// `tts:lineShear` — TTML2 §10.2.29.
    pub tts_line_shear: Option<String>,
    /// `tts:luminanceGain` — TTML2 §10.2.30.
    pub tts_luminance_gain: Option<String>,
    /// `tts:opacity` — TTML2 §10.2.31.
    pub tts_opacity: Option<String>,
    /// `tts:origin` — TTML2 §10.2.32.
    pub tts_origin: Option<String>,
    /// `tts:overflow` — TTML2 §10.2.33.
    pub tts_overflow: Option<String>,
    /// `tts:padding` — TTML2 §10.2.34.
    pub tts_padding: Option<String>,
    /// `tts:position` — TTML2 §10.2.35.
    pub tts_position: Option<String>,
    /// `tts:ruby` — TTML2 §10.2.36.
    pub tts_ruby: Option<String>,
    /// `tts:rubyAlign` — TTML2 §10.2.37.
    pub tts_ruby_align: Option<String>,
    /// `tts:rubyPosition` — TTML2 §10.2.38.
    pub tts_ruby_position: Option<String>,
    /// `tts:rubyReserve` — TTML2 §10.2.39.
    pub tts_ruby_reserve: Option<String>,
    /// `tts:shear` — TTML2 §10.2.40.
    pub tts_shear: Option<String>,
    /// `tts:showBackground` — TTML2 §10.2.41.
    pub tts_show_background: Option<String>,
    /// `tts:textAlign` — TTML2 §10.2.42.
    pub tts_text_align: Option<String>,
    /// `tts:textCombine` — TTML2 §10.2.43.
    pub tts_text_combine: Option<String>,
    /// `tts:textDecoration` — TTML2 §10.2.44.
    pub tts_text_decoration: Option<String>,
    /// `tts:textEmphasis` — TTML2 §10.2.45.
    pub tts_text_emphasis: Option<String>,
    /// `tts:textOrientation` — TTML2 §10.2.46.
    pub tts_text_orientation: Option<String>,
    /// `tts:textOutline` — TTML2 §10.2.47.
    pub tts_text_outline: Option<String>,
    /// `tts:textShadow` — TTML2 §10.2.48.
    pub tts_text_shadow: Option<String>,
    /// `tts:unicodeBidi` — TTML2 §10.2.49.
    pub tts_unicode_bidi: Option<String>,
    /// `tts:visibility` — TTML2 §10.2.50.
    pub tts_visibility: Option<String>,
    /// `tts:wrapOption` — TTML2 §10.2.51.
    pub tts_wrap_option: Option<String>,
    /// `tts:writingMode` — TTML2 §10.2.52.
    pub tts_writing_mode: Option<String>,
    /// `tts:zIndex` — TTML2 §10.2.53.
    pub tts_z_index: Option<String>,
    /// `tta:gain` — TTML2 §10.2.54.
    pub tta_gain: Option<String>,
    /// `tta:pan` — TTML2 §10.2.55.
    pub tta_pan: Option<String>,
    /// `tta:pitch` — TTML2 §10.2.56.
    pub tta_pitch: Option<String>,
    /// `tta:speak` — TTML2 §10.2.57.
    pub tta_speak: Option<String>,
    /// `itts:forcedDisplay` — IMSC 1.1 §7.8.3.
    pub itts_forced_display: Option<String>,
    /// `itts:fillLineGap` — IMSC 1.1 §7.8.6.
    pub itts_fill_line_gap: Option<String>,
    /// `ebutts:linePadding` — EBU-TT-D style extension.
    pub ebutts_line_padding: Option<String>,
    /// `ebutts:multiRowAlign` — EBU-TT-D style extension.
    pub ebutts_multi_row_align: Option<String>,
}

/// `xml:space` values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum XmlSpace {
    /// Default whitespace handling.
    Default,
    /// Preserve whitespace.
    Preserve,
}

impl XmlSpace {
    /// Label for the #204 convention.
    pub fn name(&self) -> &'static str {
        match self {
            XmlSpace::Default => "default",
            XmlSpace::Preserve => "preserve",
        }
    }
}

broadcast_core::impl_spec_display!(XmlSpace);

// ─── Embedded content elements (TTML2 §9.1) ───────────────────────

/// An `<audio>` element — TTML2 §9.1.1.
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct AudioElement {
    /// XML id.
    pub xml_id: Option<String>,
    /// XML language.
    pub xml_lang: Option<String>,
    /// XML space.
    pub xml_space: Option<XmlSpace>,
    /// `xml:base` — TTML2 §7.4.
    pub xml_base: Option<String>,
    /// `begin` time expression.
    pub begin: Option<String>,
    /// `dur` time expression.
    pub dur: Option<String>,
    /// `end` time expression.
    pub end: Option<String>,
    /// `clipBegin` time expression (§9.1.1).
    pub clip_begin: Option<String>,
    /// `clipEnd` time expression (§9.1.1).
    pub clip_end: Option<String>,
    /// `timeContainer`: "par" or "seq".
    pub time_container: Option<String>,
    /// `region` IDREF.
    pub region: Option<String>,
    /// `style` IDREFS.
    pub style: Option<String>,
    /// `animate` IDREFS.
    pub animate: Option<String>,
    /// `condition` expression.
    pub condition: Option<String>,
    /// `src` URI (§9.1.1).
    pub src: Option<String>,
    /// `type` MIME type (§9.1.1).
    pub type_: Option<String>,
    /// `ttm:role` — TTML2 §14.6.1 (§9.1.1 allows TT Metadata Namespace attributes).
    pub ttm_role: Option<String>,
    /// `ttm:roleSource` — TTML2 §14.6.2.
    pub ttm_role_source: Option<String>,
    /// Style attributes (§9.1.1 allows any TT Style Namespace attributes).
    pub style_attributes: StyleAttributes,
    /// Attributes in namespaces this crate does not model, preserved with
    /// their original `xmlns:` prefix bindings (TTML2 §7.2, #1110/TT-W1).
    pub foreign_attributes: Vec<ForeignAttribute>,
    /// Metadata children.
    pub metadata: Vec<MetadataChild>,
    /// Animation children.
    pub animations: Vec<AnimationChild>,
    /// Child `<source>` elements (§9.1.7).
    pub sources: Vec<SourceElement>,

    /// Character data directly inside `<audio>` (TTML2 §9.3 allows
    /// Character.class content; IMSC audio is usually empty).
    pub text: Option<String>,
    /// Unmodeled child elements, in document order relative to each other (their
    /// position among the modeled/metadata/animation children is not tracked;
    /// TTML2 §7.2/§7.3,
    /// #1110/TT-W1).
    pub unknown_children: Vec<UnknownElement>,
}

/// A `<chunk>` element — TTML2 §9.1.2 (base64-encoded fragment of an
/// embedded `data` resource).
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct ChunkElement {
    /// XML id.
    pub xml_id: Option<String>,
    /// `condition` expression.
    pub condition: Option<String>,
    /// `encoding`: base16/base32/base32hex/base64/base64url (§9.1.2).
    pub encoding: Option<String>,
    /// `length` (xsd:nonNegativeInteger).
    pub length: Option<String>,
    /// `xml:base` — TTML2 §7.4 (a `<chunk>` carries only this xml:* attr).
    pub xml_base: Option<String>,
    /// Character data of the chunk.
    pub text: Option<String>,
    /// Attributes in namespaces this crate does not model, preserved with
    /// their original `xmlns:` prefix bindings (TTML2 §7.2, #1110/TT-W1).
    pub foreign_attributes: Vec<ForeignAttribute>,
}

/// A `<data>` element — TTML2 §9.1.3 (an embedded binary resource, inline,
/// chunked, or by reference via `source`).
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct DataElement {
    /// XML id.
    pub xml_id: Option<String>,
    /// XML language.
    pub xml_lang: Option<String>,
    /// XML space.
    pub xml_space: Option<XmlSpace>,
    /// `xml:base` — TTML2 §7.4.
    pub xml_base: Option<String>,
    /// `condition` expression.
    pub condition: Option<String>,
    /// `encoding`: base16/base32/base32hex/base64/base64url (§9.1.3).
    pub encoding: Option<String>,
    /// `format` (data format — NCName or URI).
    pub format: Option<String>,
    /// `length` (xsd:nonNegativeInteger).
    pub length: Option<String>,
    /// `src` URI.
    pub src: Option<String>,
    /// `type` MIME type.
    pub type_: Option<String>,
    /// `ttm:role` — TTML2 §14.6.1 (§9.1.3 allows TT Metadata Namespace attributes).
    pub ttm_role: Option<String>,
    /// `ttm:roleSource` — TTML2 §14.6.2.
    pub ttm_role_source: Option<String>,
    /// Character data (when content is #PCDATA).
    pub text: Option<String>,
    /// Attributes in namespaces this crate does not model, preserved with
    /// their original `xmlns:` prefix bindings (TTML2 §7.2, #1110/TT-W1).
    pub foreign_attributes: Vec<ForeignAttribute>,
    /// Metadata children.
    pub metadata: Vec<MetadataChild>,
    /// Child `<chunk>` elements (when content is `(Metadata.class*, chunk+)`).
    pub chunks: Vec<ChunkElement>,
    /// Child `<source>` elements (when content is `(Metadata.class*, source+)`).
    pub sources: Vec<SourceElement>,
    /// Unmodeled child elements, in document order relative to each other (their
    /// position among the modeled/metadata/animation children is not tracked;
    /// TTML2 §7.2/§7.3,
    /// #1110/TT-W1).
    pub unknown_children: Vec<UnknownElement>,
}

/// A `<font>` element — TTML2 §9.1.4 (only legal inside `<resources>`).
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct FontElement {
    /// XML id.
    pub xml_id: Option<String>,
    /// XML language.
    pub xml_lang: Option<String>,
    /// XML space.
    pub xml_space: Option<XmlSpace>,
    /// `xml:base` — TTML2 §7.4.
    pub xml_base: Option<String>,
    /// `condition` expression.
    pub condition: Option<String>,
    /// `family` name.
    pub family: Option<String>,
    /// `range` (unicode range).
    pub range: Option<String>,
    /// `style`: normal/italic/oblique (§9.1.4 font style — the `style`
    /// attribute of `<font>` is this value, not an IDREFS binding).
    pub style_: Option<String>,
    /// `src` URI.
    pub src: Option<String>,
    /// `type` MIME type.
    pub type_: Option<String>,
    /// `weight`: normal/bold (§9.1.4).
    pub weight: Option<String>,
    /// `ttm:role` — TTML2 §14.6.1 (§9.1.4 allows TT Metadata Namespace attributes).
    pub ttm_role: Option<String>,
    /// `ttm:roleSource` — TTML2 §14.6.2.
    pub ttm_role_source: Option<String>,
    /// Attributes in namespaces this crate does not model, preserved with
    /// their original `xmlns:` prefix bindings (TTML2 §7.2, #1110/TT-W1).
    pub foreign_attributes: Vec<ForeignAttribute>,
    /// Metadata children.
    pub metadata: Vec<MetadataChild>,
    /// Child `<set>` animation elements (§9.1.5 content model).
    pub animations: Vec<AnimationChild>,
    /// Child `<source>` elements (§9.1.7).
    pub sources: Vec<SourceElement>,
    /// Unmodeled child elements, in document order relative to each other (their
    /// position among the modeled/metadata/animation children is not tracked;
    /// TTML2 §7.2/§7.3,
    /// #1110/TT-W1).
    pub unknown_children: Vec<UnknownElement>,
}

/// A `<resources>` container — TTML2 §9.1.6 (top-level inside `<head>`).
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct ResourcesElement {
    /// XML id.
    pub xml_id: Option<String>,
    /// XML language.
    pub xml_lang: Option<String>,
    /// XML space.
    pub xml_space: Option<XmlSpace>,
    /// `xml:base` — TTML2 §7.4.
    pub xml_base: Option<String>,
    /// Attributes in namespaces this crate does not model, preserved with
    /// their original `xmlns:` prefix bindings (TTML2 §7.2, #1110/TT-W1).
    pub foreign_attributes: Vec<ForeignAttribute>,
    /// Metadata children.
    pub metadata: Vec<MetadataChild>,
    /// Child `<data>` elements (§9.1.3).
    pub data: Vec<DataElement>,
    /// Child `<image>` elements (§9.1.5).
    pub images: Vec<ImageElement>,
    /// Child `<audio>` elements (§9.1.1).
    pub audio: Vec<AudioElement>,
    /// Child `<font>` elements (§9.1.4).
    pub fonts: Vec<FontElement>,
    /// Unmodeled child elements, in document order relative to each other (their
    /// position among the modeled/metadata/animation children is not tracked;
    /// TTML2 §7.2/§7.3,
    /// #1110/TT-W1).
    pub unknown_children: Vec<UnknownElement>,
}

/// A `<source>` element — TTML2 §9.1.7 (reference to an out-of-line or
/// alternative resource).
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct SourceElement {
    /// XML id.
    pub xml_id: Option<String>,
    /// XML language.
    pub xml_lang: Option<String>,
    /// XML space.
    pub xml_space: Option<XmlSpace>,
    /// `xml:base` — TTML2 §7.4.
    pub xml_base: Option<String>,
    /// `condition` expression.
    pub condition: Option<String>,
    /// `format` (data format — NCName or URI).
    pub format: Option<String>,
    /// `src` URI.
    pub src: Option<String>,
    /// `type` MIME type.
    pub type_: Option<String>,
    /// `ttm:role` — TTML2 §14.6.1 (§9.1.7 allows TT Metadata Namespace attributes).
    pub ttm_role: Option<String>,
    /// `ttm:roleSource` — TTML2 §14.6.2.
    pub ttm_role_source: Option<String>,
    /// Attributes in namespaces this crate does not model, preserved with
    /// their original `xmlns:` prefix bindings (TTML2 §7.2, #1110/TT-W1).
    pub foreign_attributes: Vec<ForeignAttribute>,
    /// Metadata children.
    pub metadata: Vec<MetadataChild>,
    /// Optional nested `<data>` (§9.1.7 content model: `Metadata.class*, data?`).
    pub data: Option<Box<DataElement>>,
    /// Unmodeled child elements, in document order relative to each other (their
    /// position among the modeled/metadata/animation children is not tracked;
    /// TTML2 §7.2/§7.3,
    /// #1110/TT-W1).
    pub unknown_children: Vec<UnknownElement>,
}
