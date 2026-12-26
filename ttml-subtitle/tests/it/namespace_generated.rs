//! Generated documents (#5233): namespaces declared, rebound, shadowed and
//! undeclared at random, over every element the crate models. What the parser
//! accepts must be written so that it reads back equal, in everything but the
//! prefix spellings and the places the declarations are written.
//!
//! `TTML_GENERATED_DOCS=<n>` runs more documents than the committed number.

use std::fmt::Write as _;

use ttml_subtitle::document::{
    NS_EBUTTM, NS_EBUTTS, NS_ITTM, NS_ITTP, NS_ITTS, NS_SMPTE, NS_TT, NS_TTA, NS_TTM, NS_TTP,
    NS_TTS, NS_XLINK, NS_XML, NS_XMLNS,
};
use ttml_subtitle::{Document, ForeignAttribute, InlineContent, UnknownElement, UnknownNode};

const DOCUMENTS: u64 = 1_000;

const PREFIXES: &[&str] = &[
    "a",
    "b",
    "c",
    "tt",
    "tts",
    "ttp",
    "ttm",
    "tta",
    "itts",
    "ittp",
    "ittm",
    "ebutts",
    "ebuttm",
    "smpte",
    "xlink",
    "ttmfallback0",
    "ttmfallback1",
];

const URIS: &[&str] = &[
    "urn:1",
    "urn:2",
    "urn:z",
    "urn:1",
    "urn:2",
    "urn:z?a&b",
    NS_TT,
    NS_TTS,
    NS_TTP,
    NS_TTM,
    NS_TTA,
    NS_ITTS,
    NS_ITTP,
    NS_ITTM,
    NS_EBUTTS,
    NS_EBUTTM,
    NS_SMPTE,
    NS_XLINK,
];

const ATTRIBUTES: &[(&str, &str)] = &[
    ("", "animate"),
    ("", "begin"),
    ("", "clipBegin"),
    ("", "clipEnd"),
    ("", "condition"),
    ("", "dur"),
    (NS_EBUTTS, "linePadding"),
    (NS_EBUTTS, "multiRowAlign"),
    ("", "encoding"),
    ("", "end"),
    ("", "family"),
    ("", "fill"),
    ("", "format"),
    (NS_ITTP, "activeArea"),
    (NS_ITTP, "aspectRatio"),
    (NS_ITTP, "progressivelyDecodable"),
    (NS_ITTS, "fillLineGap"),
    (NS_ITTS, "forcedDisplay"),
    ("", "length"),
    ("", "name"),
    ("", "range"),
    ("", "region"),
    ("", "repeatCount"),
    (NS_SMPTE, "backgroundImage"),
    ("", "src"),
    ("", "style"),
    ("", "timeContainer"),
    (NS_TTA, "gain"),
    (NS_TTA, "pan"),
    (NS_TTA, "pitch"),
    (NS_TTA, "speak"),
    (NS_TTM, "role"),
    (NS_TTM, "roleSource"),
    (NS_TTP, "cellResolution"),
    (NS_TTP, "clockMode"),
    (NS_TTP, "contentProfileCombination"),
    (NS_TTP, "contentProfiles"),
    (NS_TTP, "displayAspectRatio"),
    (NS_TTP, "dropMode"),
    (NS_TTP, "frameRate"),
    (NS_TTP, "frameRateMultiplier"),
    (NS_TTP, "inferProcessorProfileMethod"),
    (NS_TTP, "inferProcessorProfileSource"),
    (NS_TTP, "markerMode"),
    (NS_TTP, "permitFeatureNarrowing"),
    (NS_TTP, "permitFeatureWidening"),
    (NS_TTP, "pixelAspectRatio"),
    (NS_TTP, "processorProfileCombination"),
    (NS_TTP, "processorProfiles"),
    (NS_TTP, "profile"),
    (NS_TTP, "subFrameRate"),
    (NS_TTP, "tickRate"),
    (NS_TTP, "timeBase"),
    (NS_TTP, "validation"),
    (NS_TTP, "validationAction"),
    (NS_TTS, "backgroundClip"),
    (NS_TTS, "backgroundColor"),
    (NS_TTS, "backgroundExtent"),
    (NS_TTS, "backgroundImage"),
    (NS_TTS, "backgroundOrigin"),
    (NS_TTS, "backgroundPosition"),
    (NS_TTS, "backgroundRepeat"),
    (NS_TTS, "border"),
    (NS_TTS, "bpd"),
    (NS_TTS, "color"),
    (NS_TTS, "direction"),
    (NS_TTS, "disparity"),
    (NS_TTS, "display"),
    (NS_TTS, "displayAlign"),
    (NS_TTS, "extent"),
    (NS_TTS, "fontFamily"),
    (NS_TTS, "fontKerning"),
    (NS_TTS, "fontSelectionStrategy"),
    (NS_TTS, "fontShear"),
    (NS_TTS, "fontSize"),
    (NS_TTS, "fontStyle"),
    (NS_TTS, "fontVariant"),
    (NS_TTS, "fontWeight"),
    (NS_TTS, "ipd"),
    (NS_TTS, "letterSpacing"),
    (NS_TTS, "lineHeight"),
    (NS_TTS, "lineShear"),
    (NS_TTS, "luminanceGain"),
    (NS_TTS, "opacity"),
    (NS_TTS, "origin"),
    (NS_TTS, "overflow"),
    (NS_TTS, "padding"),
    (NS_TTS, "position"),
    (NS_TTS, "ruby"),
    (NS_TTS, "rubyAlign"),
    (NS_TTS, "rubyPosition"),
    (NS_TTS, "rubyReserve"),
    (NS_TTS, "shear"),
    (NS_TTS, "showBackground"),
    (NS_TTS, "textAlign"),
    (NS_TTS, "textCombine"),
    (NS_TTS, "textDecoration"),
    (NS_TTS, "textEmphasis"),
    (NS_TTS, "textOrientation"),
    (NS_TTS, "textOutline"),
    (NS_TTS, "textShadow"),
    (NS_TTS, "unicodeBidi"),
    (NS_TTS, "visibility"),
    (NS_TTS, "wrapOption"),
    (NS_TTS, "writingMode"),
    (NS_TTS, "zIndex"),
    ("", "type"),
    ("", "weight"),
    (NS_XLINK, "arcrole"),
    (NS_XLINK, "href"),
    (NS_XLINK, "role"),
    (NS_XLINK, "show"),
    (NS_XLINK, "title"),
    ("", "vendor"),
    (NS_TTS, "vendor"),
    (NS_EBUTTS, "vendor"),
    (NS_TT, "vendor"),
    (NS_XML, "id"),
    (NS_XML, "lang"),
    (NS_XML, "base"),
    (NS_XML, "vendor"),
    (NS_XML, "id"),
    (NS_XML, "lang"),
    (NS_XML, "base"),
];

struct Kind {
    uri: &'static str,
    local: &'static str,
    children: &'static [usize],
    text: bool,
}

const fn kind(
    uri: &'static str,
    local: &'static str,
    children: &'static [usize],
    text: bool,
) -> Kind {
    Kind {
        uri,
        local,
        children,
        text,
    }
}

const TT: usize = 0;
const HEAD: usize = 1;
const BODY: usize = 2;
const DIV: usize = 3;
const P: usize = 4;
const SPAN: usize = 5;
const BR: usize = 6;
const IMAGE: usize = 7;
const AUDIO: usize = 8;
const SOURCE: usize = 9;
const DATA: usize = 10;
const CHUNK: usize = 11;
const FONT: usize = 12;
const RESOURCES: usize = 13;
const STYLING: usize = 14;
const INITIAL: usize = 15;
const STYLE: usize = 16;
const LAYOUT: usize = 17;
const REGION: usize = 18;
const SET: usize = 19;
const METADATA: usize = 20;
const TITLE: usize = 21;
const DESC: usize = 22;
const AGENT: usize = 23;
const NAME: usize = 24;
const ITEM: usize = 25;
const EBU_METADATA: usize = 26;
const EBU_STANDARD: usize = 27;
const ALT_TEXT: usize = 28;
const FOREIGN: usize = 29;

const KINDS: &[Kind] = &[
    kind(NS_TT, "tt", &[HEAD, BODY, FOREIGN], false),
    kind(
        NS_TT,
        "head",
        &[
            METADATA,
            TITLE,
            DESC,
            AGENT,
            NAME,
            ITEM,
            EBU_METADATA,
            EBU_STANDARD,
            ALT_TEXT,
            STYLING,
            LAYOUT,
            RESOURCES,
            FOREIGN,
        ],
        false,
    ),
    kind(
        NS_TT,
        "body",
        &[
            DIV,
            DIV,
            METADATA,
            TITLE,
            DESC,
            EBU_METADATA,
            EBU_STANDARD,
            ALT_TEXT,
            SET,
            FOREIGN,
        ],
        false,
    ),
    kind(
        NS_TT,
        "div",
        &[P, P, DIV, IMAGE, AUDIO, METADATA, ALT_TEXT, SET, FOREIGN],
        false,
    ),
    kind(
        NS_TT,
        "p",
        &[SPAN, SPAN, BR, IMAGE, AUDIO, METADATA, SET, FOREIGN],
        true,
    ),
    kind(
        NS_TT,
        "span",
        &[SPAN, BR, IMAGE, AUDIO, METADATA, SET, FOREIGN],
        true,
    ),
    kind(NS_TT, "br", &[], false),
    kind(
        NS_TT,
        "image",
        &[SOURCE, METADATA, ALT_TEXT, SET, FOREIGN],
        false,
    ),
    kind(
        NS_TT,
        "audio",
        &[SOURCE, METADATA, ALT_TEXT, SET, FOREIGN],
        true,
    ),
    kind(NS_TT, "source", &[DATA, METADATA, FOREIGN], false),
    kind(NS_TT, "data", &[CHUNK, SOURCE, METADATA, FOREIGN], true),
    kind(NS_TT, "chunk", &[], true),
    kind(NS_TT, "font", &[SOURCE, SET, METADATA, FOREIGN], false),
    kind(
        NS_TT,
        "resources",
        &[DATA, IMAGE, AUDIO, FONT, METADATA, FOREIGN],
        false,
    ),
    kind(NS_TT, "styling", &[INITIAL, STYLE, STYLE, FOREIGN], false),
    kind(NS_TT, "initial", &[FOREIGN], false),
    kind(NS_TT, "style", &[FOREIGN], false),
    kind(NS_TT, "layout", &[REGION, REGION, FOREIGN], false),
    kind(NS_TT, "region", &[STYLE, METADATA, SET, FOREIGN], false),
    kind(NS_TT, "set", &[METADATA, FOREIGN], false),
    kind(
        NS_TT,
        "metadata",
        &[
            METADATA,
            TITLE,
            DESC,
            AGENT,
            NAME,
            ITEM,
            EBU_METADATA,
            EBU_STANDARD,
            ALT_TEXT,
            FOREIGN,
            FOREIGN,
        ],
        false,
    ),
    kind(NS_TTM, "title", &[FOREIGN], true),
    kind(NS_TTM, "desc", &[FOREIGN], true),
    kind(NS_TTM, "agent", &[NAME, FOREIGN], false),
    kind(NS_TTM, "name", &[FOREIGN], true),
    kind(NS_TTM, "item", &[ITEM, FOREIGN], true),
    kind(
        NS_EBUTTM,
        "documentMetadata",
        &[EBU_STANDARD, EBU_STANDARD, FOREIGN],
        false,
    ),
    kind(NS_EBUTTM, "conformsToStandard", &[], true),
    kind(NS_ITTM, "altText", &[FOREIGN], true),
    kind("", "vendor", &[FOREIGN, FOREIGN, TITLE, SPAN], true),
];

const ONCE: &[usize] = &[HEAD, BODY, STYLING, LAYOUT, RESOURCES];
/// Elements the model gives one text field: text beside child elements would
/// read back with the writer's layout whitespace around it.
const TEXT_OR_CHILDREN: &[usize] = &[AUDIO, DATA, ITEM];
const MAX_DEPTH: usize = 9;
const MAX_ELEMENTS: usize = 24;

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        ((self.0 >> 20) % n as u64) as usize
    }

    fn one_in(&mut self, n: usize) -> bool {
        self.below(n) == 0
    }

    fn pick<T: Copy>(&mut self, from: &[T]) -> T {
        from[self.below(from.len())]
    }
}

fn escaped(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;")
}

struct Generator {
    rng: Rng,
    xml: String,
    /// `(prefix, uri)`, innermost last; `""` is the default namespace.
    scope: Vec<(String, &'static str)>,
    fresh: usize,
    elements: usize,
}

impl Generator {
    fn document(seed: u64) -> String {
        let mut g = Generator {
            rng: Rng::new(seed),
            xml: String::new(),
            scope: Vec::new(),
            fresh: 0,
            elements: 0,
        };
        g.element(TT, 0);
        g.xml
    }

    fn resolves_to(&self, prefix: &str) -> &'static str {
        self.scope
            .iter()
            .rev()
            .find(|(p, _)| p == prefix)
            .map_or("", |(_, uri)| uri)
    }

    /// A name for `local` in `uri`, declaring a new prefix when none in scope
    /// has it.
    fn name(
        &mut self,
        uri: &'static str,
        local: &str,
        element: bool,
        declarations: &mut String,
    ) -> String {
        if uri == NS_XML {
            return format!("xml:{local}");
        }
        if uri.is_empty() && !element {
            return local.to_string();
        }
        let mut known: Vec<String> = self
            .scope
            .iter()
            .map(|(p, _)| p.clone())
            .filter(|p| (element || !p.is_empty()) && self.resolves_to(p) == uri)
            .collect();
        if uri.is_empty() && self.resolves_to("").is_empty() {
            known.push(String::new());
        }
        let prefix = if known.is_empty() {
            let prefix = if uri.is_empty() {
                String::new()
            } else {
                self.fresh += 1;
                format!("g{}", self.fresh)
            };
            self.declare(&prefix, uri, declarations);
            prefix
        } else {
            known.swap_remove(self.rng.below(known.len()))
        };
        if prefix.is_empty() {
            local.to_string()
        } else {
            format!("{prefix}:{local}")
        }
    }

    fn declare(&mut self, prefix: &str, uri: &'static str, declarations: &mut String) {
        let colon = if prefix.is_empty() { "" } else { ":" };
        write!(declarations, " xmlns{colon}{prefix}=\"{}\"", escaped(uri)).unwrap();
        self.scope.push((prefix.to_string(), uri));
    }

    fn declarations(&mut self) -> String {
        let mut out = String::new();
        let mut taken: Vec<&str> = Vec::new();
        while self.rng.one_in(3) {
            let prefix = if self.rng.one_in(5) {
                ""
            } else {
                self.rng.pick(PREFIXES)
            };
            if taken.contains(&prefix) {
                continue;
            }
            taken.push(prefix);
            let uri = if prefix.is_empty() && self.rng.one_in(2) {
                ""
            } else {
                self.rng.pick(URIS)
            };
            self.declare(prefix, uri, &mut out);
        }
        out
    }

    fn attributes(&mut self, declarations: &mut String) -> String {
        let mut out = String::new();
        let mut taken: Vec<(&str, String)> = Vec::new();
        while self.rng.one_in(2) {
            let (uri, local) = if self.rng.one_in(2) {
                let in_scope: Vec<&'static str> = self
                    .scope
                    .iter()
                    .map(|(p, _)| self.resolves_to(p))
                    .filter(|u| !u.is_empty())
                    .collect();
                let uri = if in_scope.is_empty() {
                    "urn:1"
                } else {
                    self.rng.pick(&in_scope)
                };
                (uri, self.rng.pick(&["x", "y"]))
            } else {
                self.rng.pick(ATTRIBUTES)
            };
            if taken.iter().any(|(u, l)| *u == uri && l == local) {
                continue;
            }
            taken.push((uri, local.to_string()));
            let name = self.name(uri, local, false, declarations);
            let value = self
                .rng
                .pick(&["1", "v&amp;&lt;\"w", "a b", "", "", " ", "  \t"]);
            write!(out, " {name}='{value}'").unwrap();
        }
        out
    }

    fn element(&mut self, index: usize, depth: usize) {
        let outer = self.scope.len();
        self.elements += 1;
        let mut declarations = self.declarations();
        let kind = &KINDS[index];
        let (uri, local) = if index == FOREIGN {
            let uri = if self.rng.one_in(4) {
                ""
            } else {
                self.rng.pick(URIS)
            };
            (uri, self.rng.pick(&["vendor", "other"]))
        } else {
            (kind.uri, kind.local)
        };
        let name = self.name(uri, local, true, &mut declarations);
        let attributes = self.attributes(&mut declarations);
        write!(self.xml, "<{name}{declarations}{attributes}").unwrap();
        let mut children: Vec<usize> = Vec::new();
        while depth < MAX_DEPTH
            && !kind.children.is_empty()
            && children.len() < 5
            && !self.rng.one_in(if depth < 3 { 6 } else { 3 })
        {
            let child = self.rng.pick(kind.children);
            if !(ONCE.contains(&child) && children.contains(&child)) {
                children.push(child);
            }
        }
        let text = kind.text
            && self.rng.one_in(2)
            && (children.is_empty() || !TEXT_OR_CHILDREN.contains(&index));
        if children.is_empty() && !text {
            self.xml.push_str("/>");
        } else {
            self.xml.push('>');
            if text {
                self.xml.push_str("t&amp;x");
            }
            for child in children {
                if self.elements >= MAX_ELEMENTS {
                    break;
                }
                self.element(child, depth + 1);
            }
            write!(self.xml, "</{name}>").unwrap();
        }
        self.scope.truncate(outer);
    }
}

/// The length of the `Debug` value at the start of `s`: up to the `,` or the
/// closing bracket after it.
fn value_len(s: &str) -> usize {
    let (mut depth, mut quoted, mut escape) = (0usize, false, false);
    for (at, c) in s.char_indices() {
        if quoted {
            quoted = escape || c != '"';
            escape = c == '\\' && !escape;
            continue;
        }
        match c {
            '"' => quoted = true,
            '(' | '[' | '{' => depth += 1,
            ',' | ')' | ']' | '}' if depth == 0 => return at,
            ')' | ']' | '}' => depth -= 1,
            _ => {}
        }
    }
    s.len()
}

fn is_layout(value: &str) -> bool {
    let text = value
        .trim_start_matches("Some(")
        .trim_start_matches("Text(")
        .trim_end_matches(')')
        .trim_matches('"');
    text.replace("\\n", "").trim().is_empty()
}

/// The model without prefix spellings, the lists of declarations in scope and
/// the whitespace the writer lays elements out with.
fn meaning(doc: &Document) -> String {
    let debug = format!("{:?}", doc.tt);
    let mut out = String::with_capacity(debug.len());
    let mut rest = debug.as_str();
    while !rest.is_empty() {
        let field = ["prefix: ", "scoped_namespaces: ", "namespace: ", "text: "]
            .iter()
            .find(|f| rest.starts_with(**f));
        if let Some(field) = field {
            let value = &rest[field.len()..];
            let len = value_len(value);
            let empty = match *field {
                "namespace: " => &value[..len] == "Some(\"\")",
                "text: " => is_layout(&value[..len]),
                _ => true,
            };
            out.push_str(field);
            out.push_str(if empty { "None" } else { &value[..len] });
            rest = &value[len..];
        } else if rest.starts_with("Text(") && is_layout(&rest[..value_len(rest)]) {
            rest = &rest[value_len(rest)..];
            rest = rest.strip_prefix(", ").unwrap_or(rest);
        } else {
            let len = if rest.starts_with('"') {
                value_len(rest)
            } else {
                rest.find([' ', '[', '(', '{'])
                    .map_or(rest.len(), |at| at + 1)
            };
            out.push_str(&rest[..len]);
            rest = &rest[len..];
        }
    }
    out.replace(", ]", "]")
}

fn first_difference(a: &str, b: &str) -> String {
    let at = a
        .bytes()
        .zip(b.bytes())
        .position(|(x, y)| x != y)
        .unwrap_or(a.len().min(b.len()));
    let part = |s: &str| {
        String::from_utf8_lossy(&s.as_bytes()[at.saturating_sub(150)..(at + 150).min(s.len())])
            .into_owned()
    };
    format!("--- read first\n{}\n--- read back\n{}", part(a), part(b))
}

fn documents() -> u64 {
    std::env::var("TTML_GENERATED_DOCS")
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(DOCUMENTS)
}

fn read(xml: &str) -> Result<Document, ttml_subtitle::Error> {
    Document::parse_str(xml, crate::test_limits())
}

fn reads_back(doc: &mut Document) -> Result<(), String> {
    let before = meaning(doc);
    let Ok(xml) = doc.to_xml() else {
        return Ok(());
    };
    let again = read(&xml).map_err(|e| format!("{e}\n--- written\n{xml}"))?;
    let after = meaning(&again);
    if before == after {
        Ok(())
    } else {
        Err(format!(
            "{}\n--- written\n{xml}",
            first_difference(&before, &after)
        ))
    }
}

#[derive(Default)]
struct Tally {
    accepted: u64,
    failed: u64,
    first: Option<String>,
}

impl Tally {
    fn add(&mut self, seed: u64, outcome: Result<(), String>) {
        self.accepted += 1;
        if let Err(why) = outcome {
            self.failed += 1;
            self.first.get_or_insert(format!("document {seed}: {why}"));
        }
    }

    fn check(self) {
        println!("{} of {} did not read back", self.failed, self.accepted);
        if let Some(first) = self.first {
            panic!(
                "{} of {} documents did not read back; {first}",
                self.failed, self.accepted
            );
        }
    }
}

#[test]
fn every_accepted_document_reads_back_equal() {
    let mut tally = Tally::default();
    let total = documents();
    for seed in 0..total {
        let source = Generator::document(seed);
        let Ok(mut doc) = read(&source) else {
            continue;
        };
        let outcome = reads_back(&mut doc);
        if let Ok(dir) = std::env::var("TTML_DUMP") {
            std::fs::write(
                format!("{dir}/{seed}"),
                format!("{}\n{}", outcome.is_ok(), doc.to_xml().unwrap_or_default()),
            )
            .unwrap();
        }
        tally.add(
            seed,
            outcome.map_err(|e| format!("{e}\n--- source\n{source}")),
        );
    }
    assert!(tally.accepted * 10 > total * 9, "{}", tally.accepted);
    tally.check();
}

fn caller_attribute(rng: &mut Rng) -> ForeignAttribute {
    let prefix = caller_prefix(rng);
    let namespace = caller_namespace(rng);
    let local = if rng.one_in(15) {
        rng.pick(&["", "x y", "a:b", "xmlns", "q>", "q&"])
    } else {
        rng.pick(&["x", "y", "z"])
    };
    let mut attribute = ForeignAttribute::new(prefix, namespace, local, "v");
    if rng.one_in(3) {
        attribute.scoped_namespaces = caller_scope(rng);
    }
    attribute
}

fn caller_prefix(rng: &mut Rng) -> Option<&'static str> {
    match rng.below(6) {
        0 => None,
        1 => Some(rng.pick(&["", "xml", "xmlns", "a b", "a:b", "é", "<"])),
        _ => Some(rng.pick(PREFIXES)),
    }
}

fn caller_namespace(rng: &mut Rng) -> Option<&'static str> {
    match rng.below(12) {
        0 => None,
        1 => Some(rng.pick(&["", NS_XML, NS_XMLNS])),
        _ => Some(rng.pick(URIS)),
    }
}

fn caller_scope(rng: &mut Rng) -> Vec<(String, String)> {
    (0..rng.below(3))
        .map(|_| {
            (
                caller_prefix(rng).unwrap_or_default().to_string(),
                caller_namespace(rng).unwrap_or_default().to_string(),
            )
        })
        .collect()
}

fn caller_unknown(rng: &mut Rng, depth: usize) -> UnknownElement {
    let prefix = caller_prefix(rng);
    let namespace = caller_namespace(rng);
    let local = if rng.one_in(30) {
        rng.pick(&["", "x y", "a:b", "q>", "/", "!x", "q&"])
    } else {
        "vendor"
    };
    let mut unknown = UnknownElement::new(prefix, namespace, local);
    if rng.one_in(3) {
        unknown.attributes.push(caller_attribute(rng));
    }
    if rng.one_in(2) {
        unknown.scoped_namespaces = Some(caller_scope(rng));
    }
    while depth < 3 && rng.one_in(2) {
        let child = caller_unknown(rng, depth + 1);
        unknown.children.push(UnknownNode::Element(Box::new(child)));
    }
    unknown
}

/// Attributes and elements a caller adds to a document it read, with any
/// prefix, namespace and scope.
fn edit(doc: &mut Document, rng: &mut Rng) {
    let edits = 1 + rng.below(4);
    for _ in 0..edits {
        let attribute = caller_attribute(rng);
        let unknown = caller_unknown(rng, 0);
        let body = doc.tt.body.get_or_insert_default();
        match rng.below(5) {
            0 => doc.tt.foreign_attributes.push(attribute),
            1 => body.foreign_attributes.push(attribute),
            2 => body.unknown_children.push(unknown),
            3 => doc.tt.unknown_children.push(unknown),
            _ => {
                if body.divs.is_empty() {
                    body.divs.push(Default::default());
                }
                let div = &mut body.divs[0];
                if div.paragraphs.is_empty() {
                    div.paragraphs.push(Default::default());
                }
                let p = &mut div.paragraphs[0];
                p.foreign_attributes.push(attribute);
                p.content.push(InlineContent::Unknown(Box::new(unknown)));
            }
        }
    }
    if rng.one_in(4) {
        doc.tt.scoped_namespaces = Some(caller_scope(rng));
    }
}

#[test]
fn a_document_the_caller_edited_reads_back_equal_or_is_refused() {
    let mut tally = Tally::default();
    let mut refused = 0;
    for seed in 0..documents() {
        let Ok(mut doc) = read(&Generator::document(seed)) else {
            continue;
        };
        edit(&mut doc, &mut Rng::new(seed ^ 0xED17));
        refused += u64::from(doc.to_xml().is_err());
        tally.add(seed, reads_back(&mut doc));
    }
    println!("{refused} refused");
    assert!(refused * 2 < tally.accepted, "{refused} refused");
    tally.check();
}
