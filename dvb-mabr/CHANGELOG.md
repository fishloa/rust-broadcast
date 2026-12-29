# Changelog

All notable changes to dvb-mabr will be documented in this file.

## [Unreleased]

## [0.9.1] - 2026-12-29
### Changed

- Dependencies: `quick-xml` 0.43; the XML reader errors keep their wording.
- Documentation: the standards table says what of each standard can be used, whether it is read or written, and what is still missing (#5269).

### Fixed

- `to_xml` refuses a character outside the XML 1.0 `Char` production in an attribute value or text node with `Error::XmlWrite(WriteRefusal::InvalidChar)`, instead of returning a document its own parser rejects (#5216).

### Security

- Reading a configuration no longer costs the length of a namespace URI times the number of elements: 1 MB with one 512 KB `xmlns:x` value took 62 s of CPU, now 8 ms (#5214).

## [0.9.0] - 2026-12-08

### Changed
- Dependency/epoch bump only (follows broadcast-common); no functional change.

## [0.8.0] - 2026-12-04
### Breaking

- `Error::XmlParse` carries the reader's message as a `String` instead of a `quick_xml::Error`, so a quick-xml release is no longer a release of this crate; no third-party type is in the public API.
- `MulticastServerConfiguration::parse_str` and `MulticastGatewayConfiguration::parse_str` take the caller's `XmlLimits`; `parse_str_with_limits` and `default_limits` are deleted (#4489).
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- `Error::TooLarge` carries `broadcast_core::error::LimitExceeded` (`what` is the bound name) instead of `{ limit: XmlLimit, max }`.
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.

## [0.7.0] - 2026-11-22
### Breaking

- Builds against `broadcast-common` 14 (its `jiff` 1.0 epoch). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2) whatever its own API diff, so this release is a major-class bump; a consumer must resolve a single `broadcast-common` 14, and any `jiff` instant it shares with this crate is a jiff 1.x type.

### Tests
- Every `StructureError`, `ServiceComponentIdentifier` and `BaselineNamespace` variant's `name()`/`Display` label is asserted against its documented token (audit 22 #3047).
- The "first singleton child wins, unknown or reordered siblings are skipped" guards are pinned for `ForwardErrorCorrectionParameters`, `EndpointAddress`, `MulticastTransportSession`, each gateway transport-session child, and the `xsi:type` component selector (which must ignore a plain `type` and any other `xsi:*` attribute) (audit 22 #3046).
- All three `@transportSecurity` values (`none`, `integrity`, `integrityAndAuthenticity`) are parsed to their typed variant and round-tripped, not only the value the fixtures happen to carry (audit 22 #3045).
- The root-element identity check is pinned: a gateway document is refused by the server entry point (and vice versa), and right-name/foreign-namespace and right-namespace/wrong-name roots are each rejected (audit 22 #3044).
- The XML envelope's trailing-comment/PI allowance, `MultipleRoots`, `CharDataOutsideRoot` and the `drain` precedence rule (a later well-formedness error outranks an earlier semantic one) are pinned with hostile input (audit 22 #3043).
- Every DOCTYPE refusal site is pinned with hostile input (inside a skipped subtree, between children, inside modelled text, and after a semantic error via `drain`), and a nested element inside a text-only element is shown not to absorb its text (audit 22 #3042).
- `ObjectCarousel` serialization is round-tripped with each of its three child lists populated on its own, so a writer regression that self-closes the element whenever any list is empty cannot silently drop carousel content (audit 22 #3041).
- The golden's `GOLDEN_BLESS` switch refuses to write when `CI` is set, with a regression test, and `fixtures/golden/mabr/PROVENANCE.md` records that no third-party validator exists for these documents, so the golden pins stability while `spec_fidelity` and `round_trip` carry correctness (audit 21 finding 62).

## [0.6.0] - 2026-11-15
### Changed
- BREAKING: `Error::XmlParse(String)` is split into typed XML failures: `Error::XmlParse(#[source] quick_xml::Error)` (the lexer), `Error::XmlInvalid(#[source] broadcast_common::xml_chars::XmlCharError)` (a character/entity/namespace/attribute validation), and `Error::InvalidStructure(StructureError)` (`Doctype` / `UnexpectedEof` / `CharDataOutsideRoot` / `NoRoot` / `MultipleRoots` / `ContentAfterRoot`), each `#[cfg(feature = "std")]`. `Error` is `Clone`/`Debug` but no longer `PartialEq`/`Eq` (`quick_xml::Error` is neither). Matching `Error::XmlParse(_)` now distinguishes the reader fault instead of a formatted message (#2734).
- BREAKING: the pull reader now carries `broadcast_common::xml_chars::XmlCharError` for an element's namespace resolution and for character data (the shared helper is typed now, #2646); its findings still surface as `Error::XmlParse` with the byte position.

## [0.5.0] - 2026-11-14
### Changed
- Major-class release for epoch purity only: no API or behaviour change in this crate; its sibling dependencies move to new caret epochs.

### Dependencies
- Sibling dependencies move to new caret epochs: `broadcast-common` 11 -> 12.

## [0.4.0] - 2026-11-07
### Added
- `MulticastServerConfiguration::parse_str_with_limits` and `MulticastGatewayConfiguration::parse_str_with_limits` take a caller-chosen `broadcast_common::xml_chars::XmlLimits`; `default_limits()` is what `parse_str` applies; `Error::TooLarge { limit, max }` reports a tripped bound.

### Fixed
- A hostile document could use unbounded memory and time: input size, element depth and count, and attribute size and count are now bounded (including inside skipped extension subtrees). Nesting past 32 levels is now `Error::TooLarge` instead of a clean parse.

### Changed
- Serialization plumbing (indenting writer, declaration, document finish) comes from `broadcast_common::xml_chars` (c2 XML unify).
- Error enums derive `Clone`, `PartialEq` and `Eq` wherever every field allows it (c6 C6-14).
- The pull parser reads attributes and events through `broadcast_common::xml_chars` instead of a private copy (c2 H8).
- XML 1.0 character-data validation (`Char` production, entity/character references) comes from `broadcast_common::xml_chars` instead of a private copy (dedupe D5).
### Dependencies
- Sibling crates move to a new epoch in this release wave: `broadcast-common` 10 -> 11. The `Cargo.toml` requirements name the new versions; no other manifest change.

## [0.3.0] - 2026-10-17
### Documentation
- README and crate-root docs rewritten to the workspace documentation standard: what the crate does and does not do, a standards-supported table (edition, scope, status), feature flags, a doctested quick start, and related crates.

### Changed (BREAKING: epoch — requires broadcast-common 10)
- Builds against new caret epochs of workspace siblings (`broadcast-common` 9 -> 10). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2), whatever its own API diff. `Serialize::to_bytes` was removed (use `try_to_bytes`); consumers must resolve a single `broadcast-common` 10.

### Changed
- Internal: optional attributes are read with `StartTag::attr_owned` instead of building a `require_attr` error and discarding it with `.ok()` (no behaviour change; the parsed values and every error path are identical). Manifest: `quick-xml` and the lint table now come from the workspace (`[lints] workspace = true`), `test-fixtures` is a dev-dependency.

## [0.2.0] - 2026-10-05
### Changed (breaking)
- **BREAKING: XML support now requires the `std` feature; hand-rolled XML
  replaced by `quick-xml`; `roxmltree` dropped.** The whole XML API
  (`MulticastServerConfiguration`/`MulticastGatewayConfiguration` and every
  element type) is gated behind `std`; a `--no-default-features` build exposes
  only `error`. Parsing is a single pass over `quick_xml::NsReader` events straight
  into the typed structs (no document tree, so hostile nesting cannot overflow
  the stack); serialization writes `BytesStart`/`BytesText` events through
  `quick_xml::Writer`, so every attribute value and text node is escaped by
  quick-xml (an
  attribute value containing `\t`/`\n`/`\r` is now written as a character
  reference so it survives a re-parse). Parse results and serialized output are
  identical to the previous release for every committed fixture. Malformed
  input stays a structured `Error::XmlParse` (a `DOCTYPE`, undefined entity,
  unbound namespace prefix, second root element, or content after the root is
  rejected).
- **Behaviour differences from the roxmltree-based parser (all follow XML 1.0):**
  - a numeric reference to a control character (`&#x1;`), or a literal one, in text or in an
    attribute is rejected with `Error::XmlParse` (it is outside the XML 1.0 `Char` production);
  - an entity reference or CDATA section before the root element is rejected
    (`&amp;<MulticastGatewayConfiguration ...>` is `Error::XmlParse`);
  - a document with more than 128 namespace declarations in scope at once is rejected with
    `Error::XmlParse` (quick-xml's namespace-binding limit);
  - an attribute value containing `\t`, `\n` or `\r` is written as `&#9;`, `&#10;`, `&#13;`
    (`serviceIdentifier="a\nb"` renders `serviceIdentifier="a&#10;b"`) so it survives a re-parse.
- **Behaviour change (#1121)**: documents that parsed before are now rejected.
  The document root's namespace is checked (not just its local name): a
  `MulticastServerConfiguration`/`MulticastGatewayConfiguration` in any
  namespace other than the 2019/2024 baseline now fails with
  `Error::UnexpectedRoot`.
- **Behaviour change (#1121)**: `ReportingLocator::proportion` now rejects a
  non-finite value (`NaN`/`inf`/`infinity` all parse as `f64` but are not valid
  `xs:decimal`/`xs:double` lexical forms, and `NaN != NaN` broke the documented
  parse -> to_xml -> parse round trip) and a value outside its documented
  `(0.0, 1.0]` range.
- `MulticastServerConfiguration` and `MulticastGatewayConfiguration` gain a
  `namespace: BaselineNamespace` field (both structs are `#[non_exhaustive]`).

### Added
- `BaselineNamespace` (`V2019`/`V2024`, with `uri()`/`name()`/`Display`): the
  baseline namespace a root declared. `to_xml` re-emits it as parsed, so a
  `schemaVersion="2"` document that declares the 2019 namespace is no longer
  rewritten to 2024 (the round trip is byte-stable).

### Fixed
- `child`/`children` (used by every element parser) now match `(namespace,
  local name)` instead of local name alone, so a private/implementation
  extension element (Annex A.1) in a foreign namespace that reuses a
  baseline local name is correctly skipped, matching this crate's own
  documented behaviour (#1121).
- `to_xml` now emits the namespace the document declared (2019 or 2024)
  instead of always emitting 2024, which previously produced a contradictory
  `xmlns="...:2024"` with `schemaVersion="1"` when re-serializing a parsed v1
  document (#1121).
- Element text (`own_text`, used for every URI/string leaf element) is no
  longer truncated at the first comment or CDATA boundary — it now
  concatenates every text-node child instead of using `roxmltree`'s
  `Node::text()`, which returns only the first one (#1121).

## [0.1.0] - 2026-08-11

### Changed
- MSRV raised to **1.95.0** (issue #949). This removes the workspace's MSRV
  split: `webrtc-runtime`'s optional `media` feature needed rustc 1.88 (via
  `rcgen`), which had grown a dedicated CI job, six `--exclude` lanes and a
  guard script to contain. Adopting let-chains and `is_multiple_of` where the
  1.95 lints require them; no functional or API change.

### Fixed

- Doc accuracy (#940): removed the `serde` feature claim from this file —
  the crate has never had a `serde` feature or dependency, only `default`
  and `std`. Removed the `flute`/`dash` crates.io keywords (`Cargo.toml`),
  since both are explicitly out of scope per the README's "Scope" section.

DVB Multicast ABR (ETSI TS 103 769 V1.2.1) session
configuration XML parser/serializer.

- `MulticastServerConfiguration` and `MulticastGatewayConfiguration` —
  top-level document types (`parse_str` / `serialize`).
- Full structural model: `MulticastSession`, `MulticastTransportSession`,
  `PresentationManifestLocator`, transport parameters, FEC, repair,
  carousel, component, gateway, and reporting types.
- Round-trip test: parse → serialize → reparse.
- `no_std` + `alloc` support.
