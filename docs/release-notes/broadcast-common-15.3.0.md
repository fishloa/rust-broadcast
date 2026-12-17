# broadcast-common 15.3.0

_Released 2026-12-17._

`broadcast-common` 15.3.0 is an additive minor. The shared XML tree keeps the namespace URI each element and attribute resolved to (`Elem::ns_uri`, `Attr::ns_uri`), which `broadcast-cpix` needs to record usage-rule filters of any namespace; namespace declarations are now normalised as Namespaces in XML 1.0 §3 requires. `crc32_mpeg2` gains a streaming form (`INIT`, `update`, `finish`) that `mpeg-ts` uses to check a section's CRC without copying it, and `compute` is about 80% faster through eight-byte table folding, with identical results.

Publish this before `mpeg-ts` 0.12.1, `broadcast-cpix` 0.1.0 and the other crates of the wave that require 15.3.0.

## Changes in detail

### Added

- `xml::Elem::ns_uri` and `xml::Attr::ns_uri` keep the namespace URI each element and attribute resolved to, so an owner can re-emit an element of a namespace its `Namespace` classifier does not name (CPIX `xs:any` usage-rule filters). Both structs are `#[non_exhaustive]`, so the new fields are additive (minor). Existing readers see the same tree as before.
- `crc32_mpeg2::{INIT, update, finish}` stream the same CRC over pieces without copying; `update(state, bytes)` continues a register and `finish` is the identity.

### Changed

- `xml_chars::namespace_of` (and so every namespace the `xml` tree reports) returns the normalized value of the declaring attribute (Namespaces in XML 1.0 §3): references in a namespace declaration are resolved instead of kept escaped, and a declaration holding a character outside the XML 1.0 `Char` production is `XmlCharError::BadChar`. A document whose namespace declarations contain no reference reads as before.
- `crc32_mpeg2::compute` folds eight bytes per step with const-generated tables: 80% faster at 188 bytes, 79% at 4096 bytes and 78% at 65536 bytes, with identical CRCs.

---

Published from tag `broadcast-common-v15.3.0`.
