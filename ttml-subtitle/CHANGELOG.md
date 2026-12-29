# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]
### Breaking

- The attributes that TTML2's element syntax boxes list together are structs held by the elements whose box lists them: `CoreAttributes` (`xml:id`, `xml:lang`, `xml:space`, `xml:base`), `TimingAttributes` (`begin`, `dur`, `end`, `timeContainer`), `BindingAttributes` (`region`, `style`, `animate`, `condition`) and `TtmAttributes` (`ttm:role`, `ttm:roleSource`). Each is read by one function and written by one, so an element's reader and writer show only what is special to it. The groups are `#[non_exhaustive]`, implement `Default` and have `with_*` setters. Convert by search and replace, `x` being the element:

  | Old field | New field | Elements |
  |---|---|---|
  | `x.xml_id`, `x.xml_lang`, `x.xml_space`, `x.xml_base` | `x.core.xml_id`, `x.core.xml_lang`, `x.core.xml_space`, `x.core.xml_base` | every element but `ChunkElement` (it keeps `xml_id` and `xml_base`) and the two EBU-TT-M elements (none) |
  | `x.begin`, `x.dur`, `x.end`, `x.time_container` | `x.timing.begin`, `x.timing.dur`, `x.timing.end`, `x.timing.time_container` | `BodyElement`, `DivElement`, `PElement`, `SpanElement`, `ImageElement`, `AudioElement`, `RegionElement` (`SetElement` keeps `begin`, `dur`, `end`: it has no `timeContainer`) |
  | `x.region`, `x.style`, `x.animate`, `x.condition` | `x.binding.region`, `x.binding.style`, `x.binding.animate`, `x.binding.condition` | `BodyElement`, `DivElement`, `PElement`, `SpanElement`, `ImageElement`, `AudioElement` (`RegionElement`, `BrElement`, `SetElement`, `StyleElement` and the others keep the ones their box lists) |
  | `x.ttm_role`, `x.ttm_role_source` | `x.ttm.role`, `x.ttm.role_source` | `BrElement`, `SetElement`, `ImageElement`, `AudioElement`, `RegionElement`, `DataElement`, `FontElement`, `SourceElement` |
  | `image.tts_extent` | `image.style_attributes.tts_extent` | `ImageElement` (the parser used to fill both; there is one place now) |

### Fixed

- `Document::to_xml` writes a modelled attribute whose value is empty (`style=""`, `tts:color=""`, …) instead of omitting it, so it reads back as the empty value the parser kept and not as absent (#5254). A document without an empty attribute is written byte for byte as before.

### Changed
- `Document::to_xml` writes `xml:id` before `xml:lang` on `<tt>` (it wrote `xml:lang` first), and an `<image>`'s `tts:extent` with its other style attributes instead of before them. Attribute order is not significant in XML; what a document says, what `flatten` returns and what `Validator` finds are unchanged, and a document without both an `xml:id` and an `xml:lang` on `<tt>` or a `tts:extent` on an `<image>` is written byte for byte as before.
- Internal: `serialize_style_attrs_skip_extent`, the five-argument timing writer and the per-element copies of the attribute lists are gone; the crate is about 550 lines shorter.
- Dependencies: `quick-xml` 0.43; the parsed documents and written bytes are unchanged.

- Documentation: the standards table says what of each standard can be used, whether it is read or written, and what is still missing (#5269).
- Tests only: the wall-clock complexity tests measure thread CPU time through `test_harness::growth::assert_linear` (a pair of sizes 16 times apart), or keep a generous hang guard, so a busy machine does not fail them.

- `Document::to_xml` leaves the document as it is: it no longer changes the namespace of a preserved attribute or element whose prefix the document binds to another URI elsewhere (#5233).
- `Document::to_xml` refuses with a `WriteRefusal` a tree built through the struct API that no reader would take: a preserved name that is not an XML name or is in the `xmlns` namespace, two attributes of one name on an element, a character outside the XML 1.0 `Char` production (#5233).

### Security

- Reading a document no longer copies every namespace declaration in scope for every element. The declarations the model keeps (`scoped_namespaces`, the prefix and namespace of foreign attributes and unknown elements) are bounded by `XmlLimits::max_namespace_ratio` and `namespace_floor_bytes`; past it the document is refused with `Error::TooLarge` naming `namespace_bytes` (#5214).

### Fixed

- `Document::to_xml` could write a preserved attribute or element under another namespace, or under a prefix it did not declare, when the document bound one prefix to several URIs, bound a conventional prefix (`ebutts`, `smpte`, ...) to a URI of its own or an extension namespace to a prefix of its own, or when a caller gave no usable prefix. Every URI now has a declared prefix and names are written by URI. A document that read back correctly before is written byte for byte as before, except that namespaces used only below `<set>` in `<font>` are declared in another order (#5233).
- `Document::to_xml` writes the children of an `<image>` or `<audio>` inside `<p>` or `<span>`, and of a `<style>` inside `<region>`, instead of dropping them (#5233).
- `Document::to_xml` no longer takes quadratic time in the number of prefixes a document declares (#5233).
- `flatten` borrows inherited region ids and style values, and works out a region's style once, so it allocates in proportion to the document and its result: a 49 KB document that allocated 37 MB takes 0.16 MB. The result is unchanged (#5233).
- `scoped_namespaces` holds the normalized URI of a declaration, as `namespace` already did, so a URI written with a reference (`&amp;`) finds its prefix and is not escaped twice when written back. A declaration whose value is not valid XML text is left out (#5214).

## [0.11.1] - 2026-12-17
### Added

- `TimeBase::from_attr`, `DropMode::from_attr`, `MarkerMode::from_attr` and `ClockMode::from_attr` read the `ttp:timeBase`, `ttp:dropMode`, `ttp:markerMode` and `ttp:clockMode` attribute values, falling back to each parameter's TTML2 initial value (`media`, `nonDrop`, `discontinuous`, `utc`) for any other value, as the document reader already did (#4574).

### Changed

- Internal: `document.rs` is split into `document/types.rs`, `document/parse.rs` and `document/write/` (elements, namespaces, helpers). Every public item keeps its path (`ttml_subtitle::document::*`), and parsing and serialization output are unchanged (#4574).

## [0.11.0] - 2026-12-08
### Changed

- Technically breaking: `FlattenLimits` is `#[non_exhaustive]`. Build it with `for_profile(profile)` and the `with_*` setters (now `const fn` where the body allows) instead of a struct literal, so a field added later takes its preset value instead of breaking the caller.

## [0.10.1] - 2026-12-05

### Added

- `FlattenLimits::for_profile` sizes the style-chain depth for the four deployment profiles (#4766).

### Changed

- Embedded preset values are measured where the harness exercises them and reasoned elsewhere; see `docs/presets/EMBEDDED-MEASUREMENTS.md` (#4834).

## [0.10.0] - 2026-12-04
### Fixed

- `flatten::flatten` resolved style references with no memo and no cycle detection: a 150-byte document (`<style xml:id="a" style="a a"/>`) made 2^depth calls and never returned. Each style is now resolved once and reused (linear in the references), a reference back into a style being resolved is skipped and reported as the new `FindingKind::StyleCycle`, and a chain past `max_style_depth` is reported as `FindingKind::StyleChainTooDeep` instead of resolving to nothing silently (#4702, R6-1). `FindingKind` is not `#[non_exhaustive]`: two variants were added.

### Breaking

- Follows the broadcast-core 0.1 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
- The fixed 64-level span, metadata and style nesting caps are gone: span and metadata nesting is bounded by the caller's `XmlLimits::max_depth` (a deeper document is `Error::TooLarge`), and `flatten::flatten` takes `FlattenLimits { max_style_depth }` (#4583).
- `Document::parse_str` and the free `parse` take the caller's `XmlLimits`; `parse_str_with_limits`, `default_limits` and the `MAX_TTML_*` constants are deleted (#4489).
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- `Error::TooLarge` carries `broadcast_core::error::LimitExceeded` (`what` is the bound name) instead of `{ limit: XmlLimit, max }`.
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.

### Added

- `flatten::flatten`: a document as timed paragraphs (absolute begin/end in nanoseconds through nested `par`/`seq` containers, `begin`/`end`/`dur` and the implicit durations of TTML2 §12.4, referential styling, region geometry in percent, whitespace and `<br/>` flow into lines of bold/italic/underline runs), with typed `Finding`s for everything it cannot carry. A `<div>` nested in a `<div>` is read from its unmodelled subtree. `ttp:timeBase="clock"` and SMPTE drop-frame timecode are refused.
- `TimeExpression::to_nanoseconds`: a parsed time expression on the document's time scale, against its frame, sub-frame and tick rates.

## [0.9.0] - 2026-11-22
### Breaking

- Builds against `broadcast-common` 14 (its `jiff` 1.0 epoch). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2) whatever its own API diff, so this release is a major-class bump; a consumer must resolve a single `broadcast-common` 14, and any `jiff` instant it shares with this crate is a jiff 1.x type.

### Fixed
- Namespace preservation no longer rewrites an outer-scope foreign attribute or element to an inner-scope `xmlns:` override URI; each item keeps its recorded prefix only while that prefix still resolves to its namespace, otherwise a fallback prefix is emitted. A foreign namespace bound to a core prefix (`tt`, `ttp`, `tts`, `ttm`, or the default namespace) now gets a fallback binding instead of silently changing the core declaration's meaning.

## [0.8.0] - 2026-11-15
### Changed
- BREAKING: the pull reader now carries `broadcast_common::xml_chars::XmlCharError` for an element's namespace resolution and for character data (the shared helper is typed now, #2646); its findings still surface as `Error::XmlParse` with the byte position.

## [0.7.0] - 2026-11-14
### Fixed
- The profile validator checks `begin`/`dur`/`end` on a `<div>` nested in a `<div>` (and its `p`/`image` descendants), which were skipped.

### Dependencies
- Sibling dependencies move to new caret epochs: `broadcast-common` 11 -> 12.

## [0.6.0] - 2026-11-08
### Removed
- BREAKING: `Error::MissingElement`, `Error::MissingAttribute`, `Error::InvalidAttribute` and `Error::Validation`, never constructed. TTML2 `tt` content is `head?, body?` (both optional) and the transcribed syntax marks no element attribute required; profile validation reports through its own report, not `Error` (#1726).

## [0.5.0] - 2026-11-07
### Added
- `Document::parse_str_with_limits` takes a caller-chosen `broadcast_common::xml_chars::XmlLimits`; `default_limits()` and `MAX_TTML_BYTES` (64 MiB), `MAX_TTML_DEPTH` (128), `MAX_TTML_ELEMENTS` (2 000 000), `MAX_TTML_ATTRIBUTE_BYTES` (64 KiB) are what `parse_str` applies; `Error::TooLarge { limit, max }` reports a tripped bound.
### Fixed
- A hostile document could use unbounded memory and time: input size, element depth and count, and attribute size and count are now bounded, including inside preserved foreign subtrees. Nesting past 128 levels is now `Error::TooLarge` instead of `Error::ConstraintViolation` or a parse.

### Removed
- BREAKING: Unused public items, with no use in the workspace beyond their own unit tests: `validate_to_result`.
- BREAKING: `Error::UnexpectedElement`, `Error::ProhibitedElement`, `Error::ProhibitedAttribute` and `Error::Serialize`: never constructed. Foreign elements are preserved and profile violations are reported as validation findings, not errors.
- BREAKING: The `serde` feature and the `serde` dependency: nothing in the crate used them.
### Changed
- Error enums derive `Clone`, `PartialEq` and `Eq` wherever every field allows it (c6 C6-14).
- The crate-root docs are the README (`#![doc = include_str!("../README.md")]`) instead of a hand-synced `//!` copy (c3 DOC1).
- The pull parser reads attributes and events through `broadcast_common::xml_chars` instead of a private copy (c2 H8).
- XML 1.0 character-data validation (`Char` production, entity/character references) comes from `broadcast_common::xml_chars` instead of a private copy (dedupe D5).
### Dependencies
- Sibling crates move to a new epoch in this release wave: `broadcast-common` 10 -> 11. The `Cargo.toml` requirements name the new versions; no other manifest change.

## [0.4.0] - 2026-10-17
### Documentation
- README and crate-root docs rewritten to the workspace documentation standard: what the crate does and does not do, a standards-supported table (edition, scope, status), feature flags, a doctested quick start, and related crates.

### Changed (BREAKING: epoch — requires broadcast-common 10)
- Builds against new caret epochs of workspace siblings (`broadcast-common` 9 -> 10). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2), whatever its own API diff. `Serialize::to_bytes` was removed (use `try_to_bytes`); consumers must resolve a single `broadcast-common` 10.

### Fixed (adversarial review of signalling/captions)
- `to_xml` no longer deletes unmodelled children: `<metadata>` (e.g. the `<smpte:image>` subtitle images of SMPTE-TT / IMSC image documents; broken since 0.3.0), `ttm:title`/`desc`/`copyright`, `ttm:name`, `ittm:altText`, `<initial>` and `<style>` stored them in `unknown_children` but never wrote them, and `ebuttm:documentMetadata` wrote its own in reverse order. Every container is now covered by `tests/unknown_children_roundtrip.rs` (a foreign-namespace marker per container plus every committed W3C IMSC fixture). The golden `edge-metadata-pure-and-impure.xml` pinned the old dropping behaviour and is re-blessed.
- The XML declaration is validated at parse (XML 1.0 §2.8 `VersionNum` `'1.' [0-9]+`, §4.3.3 `EncName`, `standalone` yes|no) and a hand-built non-`VersionNum` version falls back to `1.0` on write, so `<?xml version='1.0" standalone="maybe' ?>` can no longer be accepted and re-serialized into an unparseable document. A declaration anywhere but the very start of the document (after a comment, whitespace or PI, or a second one) is rejected (§2.8) instead of being accepted and silently moved to the front.

### Changed (BREAKING)
- `Document::parse_str` now populates `Document::xml_declaration` from the XML
  declaration (quick-xml `Decl` event; it was always `None`), and `to_xml`
  round-trips it. `XmlDeclaration::encoding` is now `Option<String>` (the
  declaration may omit it) and gains `standalone: Option<bool>`; `Default` is
  `1.0`/`UTF-8`. A `None` declaration (hand-built or declaration-less input)
  still serializes the default `<?xml version="1.0" encoding="UTF-8"?>`; a
  non-UTF-8 declared encoding is kept in the model but serialized as `UTF-8`
  (the output is UTF-8 text). A `standalone` other than yes/no is a parse error
  (#1189).
- `InlineContent` gains an `Unknown(Box<UnknownElement>)` variant: an unmodeled
  element inside `<p>`/`<span>` is kept at its original position among the text
  and spans instead of being hoisted to the end of `unknown_children` (which a
  parsed `<p>`/`<span>` no longer fills; it remains for struct-built trees and is
  written after the content). Exhaustive matches on `InlineContent` (the enum is
  `#[non_exhaustive]`) gain an arm (#1110 TT-W1/TT-W2).
- `UnknownElement::prefix` is now the prefix the element name was actually
  written with (`None` for an unprefixed, default-namespace name), instead of a
  guess from the scope that gave an unprefixed element the `tt` prefix.

### Fixed
- `to_xml` no longer drops an attribute the crate does not model on an element,
  even in a namespace it does model (`tts:`/`ttp:`/`ttm:`/`xml:`/unprefixed):
  such attributes are read-tracked and preserved as `ForeignAttribute`s
  (#1110 TT-W1). Pinned by `tests/unknown_attributes.rs`.
- `to_xml` inserted newline/indent text nodes inside `<p>` when it held a hoisted
  `<metadata>`/`<set>` (e.g. the committed `imsc1-animation-001` fixture), changing
  the paragraph's text; layout whitespace is now suppressed inside mixed content,
  and mixed foreign-element content is written verbatim (#1110 TT-W1). Goldens
  for `imsc1-animation-001` and `edge-foreign` re-blessed: the old files encoded
  the bug.
- A `<span>`'s `<metadata>`, `<set>` and unmodeled children were silently dropped
  by `to_xml` (#1110 TT-W2).
- An unprefixed foreign element carrying its own `xmlns="..."` was written
  without it and so changed namespace; the declaration is now emitted, and an
  unknown `xml:`-namespace attribute no longer gets a (forbidden) second prefix
  binding for the XML namespace.

- **BREAKING (minor)**: dropping a deeply nested, hand-built `Document` no longer overflows the stack (#1146). `SpanElement`, `MetadataElement`, `EbuttmElement` and `UnknownElement` now implement `Drop` iteratively (children are moved onto an explicit work stack), so a tree a million levels deep drops on a 256 KiB stack. A type that implements `Drop` can no longer have fields moved out of it or be used as the base of a `..base` struct update by value; clone or `mem::take` the fields instead. Parsed documents were never affected (depth is capped at 64).

## [0.3.0] - 2026-10-05

### Security
Includes fixes for privately reported security issues; no public advisory is published.

### Fixed
- `parse_span_element` and `parse_metadata_element` now enforce a maximum nesting depth of 64 levels to prevent stack overflow on deeply nested span/metadata elements.
- `Document::to_xml` no longer recurses per nesting level when serializing `<span>`/`<metadata>`/`<ebuttm:documentMetadata>` trees (and the namespace-usage scan that runs before it), so a document built directly through the struct API with very deep nesting no longer overflows the stack. Output is unchanged for all existing documents.

- **#1110 (TT-W1)**: an inner-scope `xmlns:` prefix override no longer
  silently re-points an outer-scope vendor attribute at the wrong namespace;
  the outer URI keeps a declaration of its own under a generated
  `ttmfallbackN` prefix.
- **#1110 (TT-W1)**: `<br>` and `<span>` attributes, `<p>` child ordering and
  the `xml:space`/`xml:base` attributes are no longer dropped by the
  serializer.
- **#1108 (TT-W4)**: the default `ttp:tickRate` (§7.2.11) always multiplied
  the (possibly-defaulted-to-30) frame rate by the sub-frame rate, instead
  of defaulting to 1 tick/second when no `ttp:frameRate` was actually
  specified, and ignored `ttp:frameRateMultiplier` when computing the
  effective frame rate. The multiply is now also a checked/saturating `u64`
  computation instead of an unchecked `u32` one.
- **#1108 (TT-W5)**: the clock-time and wallclock-time grammars (§12.3.1)
  were too lenient: a seconds-fraction and a `:frames` term were both
  accepted together (grammar makes them mutually exclusive), a single-digit
  `frames` term was accepted (grammar requires >= 2 digits),
  `"wallclock(10:00)junk"` was accepted (trailing content after the closing
  paren was silently discarded via `rfind` instead of rejected), and
  2-digit wallclock hours/minutes/seconds accepted a leading `+` (Rust's
  `u8::from_str` allows it; the grammar doesn't).
- **#1108 (TT-W3)**: the profile validator's module doc claimed the full
  159-row Feature/Extension disposition table and full §8/§9 provisions;
  it now documents exactly the (much smaller) set of checks actually
  implemented. Two real bugs in that implemented subset are also fixed:
  `body_has_frame_usage`'s check of `<body>`'s own `begin`/`dur`/`end` was
  nested inside the `<div>` loop, so it never ran on a `<body>` with no
  `<div>` at all (now also covers `<div>`'s own timing); and
  `begin`/`dur`/`end` values are now run through
  `time::parse_time_expression` (§12.3.1), so `begin="garbage"` is rejected
  instead of validating.

### Changed (breaking)
- **BREAKING: XML support now requires the `std` feature; hand-rolled XML
  replaced by `quick-xml`; `roxmltree` dropped.** `document`, `foreign` and
  `validation` (and their crate-root re-exports and `parse`) are gated behind
  `std`; a `--no-default-features` build exposes only `error` and `time`.
  Parsing is a single pass over `quick_xml::NsReader` events straight into
  the typed structs (an explicit stack of partially-built spans, no document
  tree, so hostile nesting cannot overflow the stack); serialization writes
  `quick_xml::Writer` events, so the `replace`-chain escaper is gone and every
  attribute value and text node on output is escaped by quick-xml (an attribute value containing `\t`/`\n`/`\r`
  is now written as a character reference so it survives a re-parse). Parse
  results and serialized output are identical to the previous release for every
  committed fixture. Malformed input stays a structured `Error::XmlParse` (a
  `DOCTYPE`, undefined entity, unbound namespace prefix, second root element, or
  content after the root is rejected).
- **Behaviour differences from the roxmltree-based parser (all follow XML 1.0):**
  - a root `<tt>` is the document even when it has a `<tt>` child element: for
    `<tt xmlns="http://www.w3.org/ns/ttml"><tt xmlns="http://www.w3.org/ns/ttml"/></tt>` the outer
    element is parsed (previously the inner one was; the inner `<tt>` is now kept as an unknown
    child). A non-`tt` wrapper root still yields its first `<tt>` child;
  - a numeric reference to a control character (`<p>&#x1;</p>`), or a literal one, in text or in
    an attribute is rejected with `Error::XmlParse`;
  - an entity reference or CDATA section before the root element is rejected;
  - a document with more than 128 namespace declarations in scope at once is rejected (quick-xml's
    namespace-binding limit);
  - an attribute value containing `\t`, `\n` or `\r` is written as `&#9;`, `&#10;`, `&#13;`
    (`region="x\ny"` renders `region="x&#10;y"`), and a `\r` in text as `&#13;`, so they survive
    a re-parse.
- **#1110 (TT-W1)**: attributes and child elements in namespaces the crate
  does not model are no longer dropped. They are kept as
  `ForeignAttribute` values (`prefix`, `namespace` URI, `local_name`, `value`
  and the `scoped_namespaces` binding each was resolved through) and as `UnknownElement`
  subtrees, and re-emitted (TTML2 §7.2/§7.3) — each element's
  `unknown_children` keep their relative document order, but their position
  *between* modeled children, `metadata` and `animations` is not tracked
  (each group lives in its own `Vec` and is emitted in a fixed group order). Every element
  type gained `foreign_attributes` and `unknown_children` fields, each
  metadata-like type also a `scoped_namespaces` field, and `MetadataChild`
  gained an `Unknown` variant (the element types are `#[non_exhaustive]`, so
  the new fields are not themselves a break for downstream crates).
- **#1110 (TT-W2)**: TTML2 §9 embedded/resource elements are modeled instead
  of dropped: `AudioElement`, `ChunkElement`, `DataElement`, `FontElement`,
  `ResourcesElement` and `SourceElement`, plus the `InlineContent::Image` and
  `InlineContent::Audio` variants (Embedded.class is legal in `<p>`/`<span>`)
  and `HeadElement::resources` / `DivElement::audio`. TTML2 §9 elements
  without a typed struct are still preserved through the foreign-content
  mechanism rather than dropped.
- **#1108 (TT-W5)**: `WallclockForm::DateTime.seconds` is now `Option<u8>`
  (was `u8`), to preserve the `hhmm-time`-vs-`hhmmss-time` distinction
  (`date-time`'s `wall-time` grammar allows omitting seconds) so
  `format_time_expression` doesn't reinsert a `:00` that wasn't in the
  source.

- **#1110 (TT-W1)** also changed these public signatures/fields:
  `Document::to_xml` now takes `&mut self` (was `&self`; it assigns fallback
  prefixes for outer-scope vendor namespaces), the `other_attributes:
  BTreeMap<(String, String), String>` field was removed from every element
  type in favour of `foreign_attributes`, and `TtElement::text: Option<String>`
  (spec-empty content) was removed. New fields `xml_base`, `ttm_role`
  / `ttm_role_source` and `xlink_href` / `xlink_role` (and siblings) were
  added to the element types that carry them (additive: the element types
  are `#[non_exhaustive]`).

## [0.2.0] - 2026-08-11

### Changed
- MSRV raised to **1.95.0** (issue #949). This removes the workspace's MSRV
  split: `webrtc-runtime`'s optional `media` feature needed rustc 1.88 (via
  `rcgen`), which had grown a dedicated CI job, six `--exclude` lanes and a
  guard script to contain. Adopting let-chains and `is_multiple_of` where the
  1.95 lints require them; no functional or API change.
### Fixed
- Doc accuracy (#941 row 3): the crate-root doc comment and the README's
  "Round-Trip Guarantee" table now disclose that foreign/unknown child
  elements are silently dropped during parsing (never re-emitted). This
  behaviour already existed and is allowed by TTML2 §7.2's extensibility
  rule; only the disclosure was missing.

## [0.1.0] - 2026-07-30

### Added

- Initial release: TTML2 / IMSC 1.1 timed-text subtitle parser and validator.
- Full TTML2 element tree (26 element types, 56 style properties) per `ttml2-syntax.md`.
- Exhaustive `<time-expression>` grammar (clock-time, offset-time, wallclock-time) with
  frame/tick/SMPTE constraint enforcement, including negative-case tests.
- IMSC 1.1 feature disposition table (159 rows) and §7.12 "must reject" structural constraints.
- Parse/validate split — callers can inspect non-conformant documents before rejecting.
- Semantic round-trip (parse → serialize → re-parse → equal); no raw-passthrough serializer.
- From-scratch authoring via `Default` on all element types — construct fully typed documents
  without parsing any XML (see `from_scratch` example).
- Real-fixture tests against 11 W3C IMSC conformance suite documents (issue #753).
- `#204` label convention: `name()` + `impl_spec_display!` on all spec/field enums.
- `#[non_exhaustive]` on all public enums.
- Per-crate `label_coverage.rs` and `non_exhaustive_coverage.rs` drift guards.
- Three runnable examples (`parse_document`, `validate_document`, `from_scratch`).
- Spec citations in all module docs (TTML2 + IMSC 1.1 section references).

### Known limitations

- **IMSC §7.12.1.2** (region overlap) is not enforced. Computing region
  coordinate intersection requires the full TTML2 §10.4 style resolution
  cascade (specified → computed → used values through the `style` chain,
  `initial` elements, and spec defaults), which is deferred to a future
  release. The maximum-region-count constraint (§7.12.1.3) and Image Profile
  text-element prohibition (§9.4.1) are enforced.

- **Serialized XML is semantically equivalent but not byte-identical to parsed input.**
  The divergence is enumerated and verified in README.md §Round-Trip Guarantee.
  In brief: XML declaration is lost (roxmltree skips it), comments and PIs are not
  stored (parser skips them), `other_attributes` are not reserialized (serializer
  only emits known attributes), attribute order is deterministic but not preserved,
  namespace prefixes are generated by the serializer, and whitespace/indentation is
  regenerated. The typed model is the sole source of truth — there is no raw echo.

[Unreleased]: https://github.com/fishloa/rust-broadcast/compare/v0.1.0...HEAD
