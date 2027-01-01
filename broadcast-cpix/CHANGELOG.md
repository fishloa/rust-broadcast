# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Documentation

- Links between the pages of the documentation stay on docs.rs (#5417).

## [0.1.2] - 2027-01-01
### Changed

- Dependencies: `aes` 0.9, `cbc` 0.2, `cipher` 0.5, `hmac` 0.13 and `sha2` 0.11 (RustCrypto 0.13 generation). Decrypted content keys and written documents are byte-identical; the known-answer tests and CPIX documents decrypt as before.
- Documentation: the standards table says what of each standard can be used, whether that part is read or written, and what is still missing (#5269).

### Security

- The namespace URIs kept for unknown usage-rule filters are bounded by `Limits::xml`'s `max_namespace_ratio` and `namespace_floor_bytes`, so one long URI and many small filters no longer cost the product of the two; past the bound the document is refused with `XmlError::Limit` naming `namespace_bytes`. The URIs of the namespaces CPIX defines are not copied while reading (#5214).

## [0.1.1] - 2026-12-22
### Fixed

- `SignatureInfo::reference_uris` was always empty for a real signed document: `ds:Reference` was looked up as a direct child of `ds:Signature` instead of under `ds:SignedInfo` (#5128). Signatures are still recorded, never verified.

## [0.1.0] - 2026-12-17
First release. The crate has never been published, so nothing below is a change for an existing caller; the entries describe what 0.1.0 contains.

### Added

- DASH-IF CPIX 2.3 (also ETSI TS 103 799 V1.1.1) typed document model: the `CPIX` root and its six lists, `DeliveryData` with X509 certificate, document key and `MACMethod`, content keys (KID, explicit IV, CENC scheme from `broadcast_core::cenc::CencScheme`, `PlainValue` or `EncryptedValue` with its `ValueMAC`), DRM systems (PSSH, `ContentProtectionData`, `URIExtXKey`, HLS, Smooth and HDS signalling), key periods by index or `xs:dateTime`, usage rules with all five filter types, update history, list `id`/`updateVersion` metadata, and a recorded `ds:Signature` (`id`, `Reference@URI`).
- A bounded reader over `broadcast_common::xml` for UTF-8 (with or without BOM) and UTF-16LE/BE with BOM, every count bounded by the caller's `Limits` (`Limits::for_profile` with `Embedded`, `Device` and `Server` presets and `with_*` setters; no `Default`). `Profile` is re-exported from `broadcast_core`. Count-limit hits return the core `LimitExceeded` error.
- Usage-rule filters the specification does not define (§5.2.13.1), in any namespace including an undefined CPIX-namespace element, are recorded as typed unknown filters (namespace URI, local name, attributes, children, text), so a rule carrying one is unusable rather than read as broader.
- A canonical writer that rebuilds every element from typed fields and never echoes source bytes; it keeps element and attribute sets and schema validity, writes `explicitIV` as base64 (or as UUID text when it was read in that legacy form, which the parse flags), and never invents a `DocumentKey@Algorithm` the source omitted. Its output differences from the input (comments, attribute order, prefixes, whitespace, UTF-16 to UTF-8, signatures dropped) are listed in the README.
- `crypto::decrypt_content_key`: HMAC-SHA512 verification of each `CipherValue` before AES-256-CBC decryption, with the document and MAC keys the caller unwrapped with its RSA key passed in `DeliveryKeys`; both algorithm URIs are checked (RSA-OAEP-MGF1P, or the §9.4 default when absent). `None` instead of keys is accepted only for a clear `PlainValue`-only document.
- Trust model (#4971, #4972): XML signatures are recorded but never verified, and `ValueMAC` does not cover the KID a key is filed under, so `decrypt_content_key` takes a required `TrustedTransport` attestation for every document, signed or not, and refuses a `PlainValue` key in a document that also carries `DeliveryData` (`Error::PlainValueWithDeliveryData`). The crate root and README state the key-to-KID binding gap.
- Secret handling: `KeyBytes`, `DecryptedKey` and `DeliveryKeys` are redacted in `Debug` and zeroized on drop (best effort for borrowed bytes), as are the decrypted content-key buffer and its scratch, also when decryption fails.
- Tests against every published DASH-IF CPIX test vector (counts, system ids and decrypted key values from the upstream readme), an OpenSSL oracle that unwraps the real document and MAC keys from `Cert1.pfx`, and an `xmllint` validation of every writer output against the CPIX XSD. Examples `read_keys` and `build_request`. The `transmux_cpix` fuzz target parses arbitrary documents and plans keys from them through `transmux`.

