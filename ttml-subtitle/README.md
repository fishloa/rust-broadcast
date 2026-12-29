# ttml-subtitle

[![Crates.io](https://img.shields.io/crates/v/ttml-subtitle.svg)](https://crates.io/crates/ttml-subtitle)
[![docs.rs](https://img.shields.io/docsrs/ttml-subtitle)](https://docs.rs/ttml-subtitle)
[![License](https://img.shields.io/crates/l/ttml-subtitle)](https://github.com/fishloa/rust-broadcast#license)

W3C TTML2 / IMSC 1.1 timed-text subtitle parser, serializer and (partial) IMSC profile validator.
The [crate-root guide](https://docs.rs/ttml-subtitle) has the quickstart, the
`How do I...` task index, the module map and feature flags.

## Install

```toml
[dependencies]
ttml-subtitle = "0.11"
```

## What it does / what it does not

**Does.** Parses a TTML2 document (the XML subtitle format used by IMSC, EBU-TT-D
and DASH/CMAF text tracks) into a typed tree, serializes the tree back to XML,
and checks a documented subset of the IMSC 1.1 Text and Image Profile
constraints. Parsing and validation are separate passes, so you can inspect a
non-conformant document before deciding to reject it. Users are subtitle
packagers, QC tools and converters that need the model rather than a rendering.

**Does not.**
- It does not render, lay out or burn in subtitles, and does not resolve style
  inheritance or region geometry in the typed tree; the separate `flatten`
  pass resolves style references and region flow for text converters.
- It is not a full IMSC conformance checker: `valid: true` means only that the
  implemented checks passed (see "Standards supported").
- It does not convert TTML to WebVTT/SRT itself; `caption-convert` uses the
  `flatten` pass to do that and owns the WebVTT/SRT writers. It does not decode
  image data carried in `<image>` / `smpte:image`.
- It does not package TTML into ISO BMFF (`transmux` does that).
- Comments, processing instructions and attribute order are not preserved (see
  "Round-Trip Guarantee"); round-trip is semantic, not byte-exact.

## Standards supported

| Standard and edition | What you can use | Read / write | Still missing |
|---|---|---|---|
| W3C TTML2 (Recommendation 08 Nov 2018) | Document structure as a typed tree: `tt`, `head`, `styling`, `layout`, `body`, `div`, `p`, `span`, `br`, `region`, `style`, `set`, and the resource elements of §9 (`image`, `audio`, `font`, `data`, `chunk`, `source`, `resources`); unmodelled elements and foreign attributes are kept as `UnknownElement` and `ForeignAttribute` | both | Animation and the metadata vocabulary are kept as elements, not interpreted; a `<div>` nested in a `<div>` is held as an unmodelled subtree |
| W3C TTML2 | The `tts:*` style attributes as typed fields of `StyleAttributes` | both | Inheritance and computed values (see `flatten` for the resolved text case) |
| W3C TTML2 §10.1, §12, §8.1.5 to §8.1.7 | `flatten`: every paragraph with absolute begin and end times (nested `par` and `seq`, `begin`, `end`, `dur`, frame and tick units), its region, text alignment and styled runs | read | What a plain-text caption cannot carry is reported as a `Finding`; the relative order of a nested `<div>`'s paragraphs inside `seq` is not kept |
| W3C TTML2 | The `<time-expression>` grammar: clock time, offset time, wallclock time, with frame, tick and SMPTE constraints (`time::parse_time_expression`, `no_std`) | read | none known (not compared with the text) |
| W3C TTML2 | Content profiles and features (`ttp:profile`, `ttp:contentProfiles`) | both | Held as attributes, not interpreted |
| W3C IMSC 1.1 (Recommendation 08 Nov 2018, edited 27 Apr 2020) | Text and Image Profile checks: profile claim (§7.9), at most 4 regions (§7.12.1.3), aspect ratio exclusion (§7.12.4, §7.12.5), `frameRate` when frame terms are used (§7.12.7), at most 4 `textShadow` values (§8.4.11), no `<p>` in an Image Profile `<div>` (§9.4.1), well-formed time expressions (§12.3.1) | check | Region overlap and extent (§7.12.1.2), extent of the root container (§7.12.6), constraints on `<region>`, the Image Profile `<image>` and `smpte:backgroundImage` checks (§9.4.4, §9.4.5), timing of `<span>`; the 159-row feature table is transcribed in `private/specs-verified/w3c/ttml-subtitle/imsc11-profiles.md` and not enforced (#1108). `valid: true` means these checks passed, not that the document conforms |
| W3C IMSC 1.0 and 1.0.1 (`ImscVersion::V1_0`) | The same checks with the rule that exists only in IMSC 1.1 (frame rate) switched off | check | IMSC 1.2 |
| XML 1.0 §2.8, §4.3.3 | The XML declaration: version, encoding and standalone, checked when reading and kept in `Document::xml_declaration` | both | Comments and processing instructions are dropped; input must be UTF-8 text |

## Feature flags

| Feature | Default | Effect |
|---|---|---|
| `std` | yes | Enables `Document`, foreign-content types and `validation` (they are built on `quick-xml`, which needs `std`). Without it only `error` and the `time` expression parser remain (`no_std` + `alloc`). |

## Quick start

```rust
use broadcast_common::xml_chars::XmlLimits;
use ttml_subtitle::Document;

let limits = XmlLimits::for_profile(broadcast_core::Profile::Server)
    .with_max_bytes(64 << 20)
    .with_max_depth(128)
    .with_max_elements(2_000_000)
    .with_max_attribute_bytes(64 * 1024)
    .with_max_attributes(256);

let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<tt xml:lang="en" xmlns="http://www.w3.org/ns/ttml"
   xmlns:ttp="http://www.w3.org/ns/ttml#parameter"
   ttp:contentProfiles="http://www.w3.org/ns/ttml/profile/imsc1.1/text">
  <body><div><p begin="0s" end="5s">Hello</p></div></body>
</tt>"#;

let doc = Document::parse_str(xml, limits).unwrap();
let body = doc.tt.body.as_ref().unwrap();
assert_eq!(body.divs[0].paragraphs[0].timing.begin.as_deref(), Some("0s"));
```

Runnable examples:

```bash
cargo run -p ttml-subtitle --example parse_document
cargo run -p ttml-subtitle --example validate_document
cargo run -p ttml-subtitle --example from_scratch
cargo run -p ttml-subtitle --example flatten_document
```

## What is implemented

- **Model:** `Document`, `TtElement`, `HeadElement`, `BodyElement`,
  `DivElement`, `PElement`, `SpanElement`, `BrElement`, `RegionElement`,
  `StyleElement`, `SetElement`, `StyleAttributes`, and the resource elements;
  `InlineContent` keeps text and spans in document order. The attributes that
  TTML2's element syntax boxes list together are groups an element holds when its
  box lists them: `CoreAttributes` (`xml:*`), `TimingAttributes`,
  `BindingAttributes` (`region`, `style`, `animate`, `condition`) and
  `TtmAttributes`, so a paragraph's start is `p.timing.begin`. All types implement
  `Default` (the groups also have `with_*` setters), so documents can be authored
  from scratch and `Document::to_xml` serializes them.
- **Time:** `TimeExpression` and `time::parse_time_expression`.
- **Foreign content:** `ForeignAttribute`, `UnknownElement`, `UnknownNode`.
- **Flatten:** `flatten::flatten(doc, limits)` resolves timing, referential
  styling, region flow and inline text into timed paragraphs; uncarryable facts
  are `Finding`s, including `FindingKind::StyleCycle` and
  `FindingKind::StyleChainTooDeep`. The caller supplies `FlattenLimits`.
- **Validation:** `Validator::new(Profile, ImscVersion)` returning a
  `ValidationResult` listing every violation found (not just the first).
- **Errors:** `Error` / `Result`.
- **Real-fixture tests:** 11 W3C IMSC conformance documents under
  `../fixtures/subtitles/` (provenance in `../fixtures/subtitles/PROVENANCE.md`) plus golden
  files, truncation and XML-escaping tests.

## Design notes

- Parse then validate: two independent passes.
- XML reading and writing go through `quick-xml` only; the serializer generates
  output from typed fields (no raw passthrough), guarded by `workspace-guards/tests/guards/no_dom.rs`.
- Semantic round-trip: parse -> serialize -> re-parse yields an equal document.
- Public enums are `#[non_exhaustive]`; errors are structured (`thiserror`).
- `no_std` + `alloc` only for `time` and `error`.

## Related crates

Depends on `broadcast-common` and `broadcast-core` (error/length helpers) and `quick-xml`.
`caption-convert` consumes `flatten` for TTML/IMSC source conversion;
`transmux` packages subtitle tracks; `dvb-subtitle` handles DVB bitmap
subtitles (a different format).

## MSRV and licence

Rust 1.95.0. MIT OR Apache-2.0.

## Round-Trip Guarantee

The crate provides **semantic** round-trip fidelity, not byte-identity. Parsing a document,
serializing the typed model, and re-parsing yields an equal document (`parse → serialize →
re-parse → equal`). But the serialized XML will differ from the input in the following
ways (each verified against the crate's `quick-xml`-based reader, not assumed):

| Category | Status | Reason |
|---|---|---|
| XML declaration | **Preserved** (version, encoding, standalone) | Read into `Document::xml_declaration` and written back; a UTF-8 spelling of the encoding is kept, any other is written as `UTF-8`; a hand-built document gets `<?xml version="1.0" encoding="UTF-8"?>` |
| Comments | **Lost** (parser) | `quick-xml` *does* report comments (`Event::Comment`), but the parser does not store them |
| Processing instructions | **Lost** (parser) | `quick-xml` *does* report PIs (`Event::PI`), but the parser does not store them |
| Foreign attributes (attributes in namespaces this crate does not model, e.g. vendor or `ebuttm:` extensions) | **Preserved** (TT-W1) | Kept as `ForeignAttribute` triples `(namespace URI, local name, value)` with the `xmlns:` prefix holding the value was resolved through |
| Foreign/unknown child elements (elements not in this crate's explicitly modeled set, whether in a foreign namespace or an unrecognized `tt:` element) | **Preserved** (TT-W1) | Kept as an `UnknownElement` subtree (name, namespace, attributes, children, text) on the element that carried them; their relative order among themselves is preserved, but their position between the element's modeled children/metadata/animations is not (each group is emitted in a fixed order). Allowed by TTML2 §7.2/§7.3 |
| Attribute order | **Deterministic, not preserved** (parser) | `quick-xml` *does* preserve attribute document order, but the parser collects known attrs into named fields and serializes them in a fixed code order (preserved foreign attributes keep their document order) |
| Namespace prefix spelling | **Deterministic, not preserved** (quick-xml + serializer) | `quick-xml`'s `NsReader` resolves QNames to `(namespace_uri, local_name)` pairs; the prefix a *modeled* attribute used is not exposed, so the serializer uses the fixed conventional prefixes (`tts:`, `ttp:`, …). A *preserved* namespace is re-declared under the prefix it originally used; when two URIs need the same prefix the later one gets a generated `ttmfallbackN` binding (XML forbids one prefix bound to two URIs at once), so the URI round-trips even when its spelling does not |
| `xmlns:` scope | **Widened to `<tt>`** | A `xmlns:` declaration written on an inner element is re-emitted on `<tt>`; widening a namespace scope leaves every resolved name unchanged, but it does mean an inner-scope override of a prefix is only reproduced through a `ttmfallbackN` binding for the outer URI |
| Whitespace / indentation | **Deterministic, not preserved** | Indentation is always 2-space, closing tags always on new lines; interstitial whitespace-only text nodes are preserved by the parser but may differ in placement on re-serialization |

The invariant that *must* hold: a document constructed entirely via the public types (no
parsed input) will serialize and re-parse to an equal document. This is tested by the
`from_scratch` example.

## Profile Validation

```rust
use broadcast_common::xml_chars::XmlLimits;
use ttml_subtitle::{Document, validation::{Validator, Profile, ImscVersion}};

let limits = XmlLimits::for_profile(broadcast_core::Profile::Server)
    .with_max_bytes(64 << 20)
    .with_max_depth(128)
    .with_max_elements(2_000_000)
    .with_max_attribute_bytes(64 * 1024)
    .with_max_attributes(256);

# let xml = r#"<tt xml:lang="en" xmlns="http://www.w3.org/ns/ttml"
#    xmlns:ttp="http://www.w3.org/ns/ttml#parameter"
#    ttp:contentProfiles="http://www.w3.org/ns/ttml/profile/imsc1.1/text">
#   <body><div><p begin="0s" end="5s">Hello</p></div></body>
# </tt>"#;
let doc = Document::parse_str(xml, limits).unwrap();

let validator = Validator::new(Profile::Text, ImscVersion::V1_1);
let result = validator.validate(&doc);
if result.valid {
    println!("Valid IMSC 1.1 Text Profile document");
} else {
    for err in &result.errors {
        println!("{}: {}", err.constraint, err.detail);
    }
}
```
