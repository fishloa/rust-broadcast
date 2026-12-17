# broadcast-cpix 0.1.0

_Released 2026-12-17._

First release of `broadcast-cpix`: the DASH-IF CPIX 2.3 content-key exchange document (also ETSI TS 103 799 V1.1.1) as a typed model, a bounded reader, a canonical writer and content-key decryption. A packager uses it to read a key server's response and hand the keys to `transmux`'s CENC stages (feature `cpix` there), or to write a request.

## What it does

- Reads all six CPIX lists into typed values, from UTF-8 or BOM-marked UTF-16, with every count bounded by the caller's `Limits` (`for_profile` presets for `Embedded`, `Device` and `Server`; no `Default`).
- Writes a canonical document from those typed values, never from source bytes; the README lists every way its output may differ from the input.
- Verifies HMAC-SHA512 over each `CipherValue` and decrypts AES-256-CBC content keys with the document and MAC keys the caller has unwrapped with its own RSA key (the crate has no RSA dependency).

## Trust model

Read this before relying on a decrypted key's KID. CPIX's `ValueMAC` covers the encrypted key only, not the KID it is filed under, so two keys can be swapped between KIDs without breaking either MAC, and this crate records `ds:Signature` but does not verify XML signatures (#4972). `decrypt_content_key` therefore requires a `TrustedTransport` value for every document, as the caller's statement that the document came over an authenticated channel or from trusted storage, and refuses a clear `PlainValue` key in a document that also carries `DeliveryData` (#4971). Key material is redacted in `Debug` and zeroized on drop on a best-effort basis.

## Verification

Every published DASH-IF CPIX test vector is parsed and its decrypted keys compared with the upstream readme; an OpenSSL test unwraps the real document and MAC keys from the vectors' `Cert1.pfx`; and every writer output is validated against the CPIX XSD with `xmllint`. The `transmux_cpix` fuzz target parses arbitrary documents.

Requires `broadcast-common` 15.3.0 (namespace URIs on the shared XML tree), which publishes first.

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

---

Published from tag `broadcast-cpix-v0.1.0`.
