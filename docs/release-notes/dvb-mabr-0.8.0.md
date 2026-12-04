---
status: DRAFT
---

# dvb-mabr 0.8.0

_Released 2026-12-04._

This release follows 0.7.x. XML parsing now takes the caller's `XmlLimits` directly, and the error type no longer exposes a `quick-xml` error or a library-chosen limit to callers. The wire traits move to `broadcast-core` 0.1 and struct-like error variants become `#[non_exhaustive]`. This release is breaking for callers of the two configuration parsers and for code that matches on `Error::TooLarge` or `Error::XmlParse`.

## Highlights

- **Caller-owned XML bounds.** `MulticastServerConfiguration::parse_str` and `MulticastGatewayConfiguration::parse_str` take an `XmlLimits` value. `parse_str_with_limits` and `default_limits` are deleted, so a parser cannot pick its own document, depth, element or attribute bounds (#4489).
- **No third-party type in the public error.** `Error::XmlParse` carries the reader's message as a `String` instead of a `quick_xml::Error`. A quick-xml upgrade is no longer a release of this crate.
- **Shared limit kind.** `Error::TooLarge` carries `broadcast_core::error::LimitExceeded`, whose `what` names the bound instead of an `XmlLimit` plus a bare maximum.
- **One wire contract.** `Parse`, `Serialize` and the other wire modules come from `broadcast-core`, which `broadcast-common` does not re-export.

```rust
use broadcast_common::xml_chars::XmlLimits;
use dvb_mabr::MulticastServerConfiguration;

let limits = XmlLimits {
    max_bytes: 1 << 20,
    max_depth: 16,
    max_elements: 10_000,
    max_attribute_bytes: 4096,
    max_attributes: 32,
};
let config = MulticastServerConfiguration::parse_str(xml, limits)?;
```

## Breaking changes and migration

- Replace `parse_str_with_limits(xml, limits)` with `parse_str(xml, limits)` for both configuration types. Remove any call to `default_limits` and choose the numbers at the application boundary.
- A match on `Error::TooLarge { limit: XmlLimit::.., max }` becomes a match on `broadcast_core::error::LimitExceeded`, reading `what`, `limit` and `value`. A pattern on the shared kind needs `..`.
- `Error::XmlParse(quick_xml::Error)` becomes `Error::XmlParse(String)`; use the message string rather than the third-party error type.
- Import `Parse`, `Serialize`, `len`, `bits`, `error`, `reserved`, `timescale` and `wire` from `broadcast_core`, not `broadcast_common`. Struct-like variants of this crate's error are `#[non_exhaustive]`.

## Fixed

No functional fixes in this release. The parser's behaviour under a given `XmlLimits` value is unchanged; the caller now chooses that value.

## Full changelog

## [0.8.0] - 2026-12-04
### Breaking

- `Error::XmlParse` carries the reader's message as a `String` instead of a `quick_xml::Error`, so a quick-xml release is no longer a release of this crate; no third-party type is in the public API.
- `MulticastServerConfiguration::parse_str` and `MulticastGatewayConfiguration::parse_str` take the caller's `XmlLimits`; `parse_str_with_limits` and `default_limits` are deleted (#4489).
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- `Error::TooLarge` carries `broadcast_core::error::LimitExceeded` (`what` is the bound name) instead of `{ limit: XmlLimit, max }`.
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.

---

Published from tag `dvb-mabr-v0.8.0`.
