# broadcast-common 15.3.0

_Released 2026-12-17._

### Added

- `xml::Elem::ns_uri` and `xml::Attr::ns_uri` keep the namespace URI each element and attribute resolved to, so an owner can re-emit an element of a namespace its `Namespace` classifier does not name (CPIX `xs:any` usage-rule filters). Both structs are `#[non_exhaustive]`, so the new fields are additive (minor). Existing readers see the same tree as before.
- `crc32_mpeg2::{INIT, update, finish}` stream the same CRC over pieces without copying; `update(state, bytes)` continues a register and `finish` is the identity.

### Changed

- `xml_chars::namespace_of` (and so every namespace the `xml` tree reports) returns the normalized value of the declaring attribute (Namespaces in XML 1.0 §3): references in a namespace declaration are resolved instead of kept escaped, and a declaration holding a character outside the XML 1.0 `Char` production is `XmlCharError::BadChar`. A document whose namespace declarations contain no reference reads as before.
- `crc32_mpeg2::compute` folds eight bytes per step with const-generated tables: 80% faster at 188 bytes, 79% at 4096 bytes and 78% at 65536 bytes, with identical CRCs.

---

Published from tag `broadcast-common-v15.3.0`.
