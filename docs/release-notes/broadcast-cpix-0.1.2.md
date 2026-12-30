# broadcast-cpix 0.1.2

_Released 2026-12-30._

For hosts that parse CPIX documents from outside. Unknown usage-rule filters no longer cost memory in the product of the number of filters and the length of a namespace URI, and RustCrypto dependencies move to the 0.13 generation.

## Security

**Bounded namespace text.** The namespace URIs kept for unknown usage-rule filters are now bounded by `Limits::xml`'s `max_namespace_ratio` and `namespace_floor_bytes`; past the bound the document is refused with `XmlError::Limit` naming `namespace_bytes`. The URIs of the namespaces CPIX itself defines are not copied while reading (#5214).

## Changed

- Dependencies: `aes` 0.9, `cbc` 0.2, `cipher` 0.5, `hmac` 0.13 and `sha2` 0.11, `quick-xml` 0.43. Decrypted content keys and written documents are byte-identical (#5269).

## Upgrading

No API break. Real CPIX documents stay well inside the new namespace limits.

---

Published from tag `broadcast-cpix-v0.1.2`.
