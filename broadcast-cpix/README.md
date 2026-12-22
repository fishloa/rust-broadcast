# broadcast-cpix

DASH-IF CPIX 2.3 document model, reader, canonical writer and content-key
decryptor: read a key server's CPIX response, write a CPIX request, and
decrypt the content keys it carries for `transmux`'s CENC stages. `std` only;
MSRV 1.95.0. The crate has no cargo features.

## Install

```toml
[dependencies]
broadcast-cpix = "0.1.1"
```

## Coverage

| CPIX 2.3 structure | Spec | Modelled |
|---|---|---|
| `CPIX` root attributes and six lists | §5.2.1 | yes |
| `DeliveryDataList`/`DeliveryData`, X509 cert, document key, MACMethod | §5.2.2–5.2.3, §6.1 | yes |
| `ContentKeyList`/`ContentKey` (kid, IV, hierarchy, CENC scheme, Plain/Encrypted + MAC) | §5.2.4–5.2.5 | yes |
| `DRMSystemList`/`DRMSystem` (PSSH, ContentProtection, URIExtXKey, HLS, Smooth, HDS) | §5.2.6–5.2.8 | yes |
| `ContentKeyPeriodList` (index or start/end `xs:dateTime`) | §5.2.9–5.2.10 | yes |
| Usage rules, all five filter types and recorded unknown `xs:any` filters | §5.2.11–5.2.13.1 | yes (unknown filters make a rule unusable) |
| `UpdateHistoryItemList` | §5.2.14–5.2.15 | yes |
| `ds:Signature` | §6.1.3 | recorded (`id`, `Reference@URI`), never verified or emitted |
| AES-256-CBC content keys, HMAC-SHA512 | §6.1.2, §6.1.4 | yes |

Sources: `private/specs-verified/dash/cpix/cpix-2.3-dashif.md`,
`private/specs-verified/dash/cpix/cpix-2.3-key-data-structure.md` and the XSDs in
`private/specs-verified/dash/cpix/xsd/`. All clause numbers above refer to those
transcriptions of the published DASH-IF CPIX 2.3 edition (also ETSI TS 103799
V1.1.1).

## Reader and writer

```rust
use broadcast_cpix::{Limits, Profile, parse_str};

let limits = Limits::for_profile(Profile::Embedded)
    .with_max_keys(64)
    .with_max_signatures(8);
let xml = r#"<CPIX xmlns="urn:dashif:org:cpix" version="2.3"/>"#;
let doc = parse_str(xml, &limits)?;
let canonical = doc.to_xml()?;
assert_eq!(doc, parse_str(std::str::from_utf8(&canonical)?, &limits)?);
# Ok::<(), Box<dyn std::error::Error>>(())
```

The reader accepts UTF-8 with/without a BOM and UTF-16LE/BE with a BOM.
Every count is a caller-supplied bound; there is no `Limits::default()`.
`Profile` is re-exported from `broadcast_core`: its `Embedded`/`Server` values
are preset selectors, not CPIX spec enums, so they intentionally have no
`name()`/`Display`.

Output differences from input are deliberate: comments are dropped, attribute
order is normalised, prefixes are fixed (`cpix`, `pskc`, `enc`, `ds`), whitespace
is canonicalised, empty elements use the self-closing form, UTF-16 input is
emitted as UTF-8, and every `ds:Signature` is dropped. The writer builds only
from typed fields; it never echoes source bytes.

## Decryption

The caller unwraps the 256-bit document key and the MAC key from
`DeliveryData/DocumentKey` and `MACMethod/Key` with its RSA private key and
passes both in `DeliveryKeys::new(document_key, mac_key)`; this crate has no
RSA dependency and never prints key material in `Debug`.
`crypto::decrypt_content_key(doc, index, Some(&keys), transport)` requires
`MACMethod@Algorithm` to be HMAC-SHA512 and checks the RSA wrapping algorithm
(RSA-OAEP-MGF1P, or the §9.4 default when absent). It verifies HMAC-SHA512
over each `CipherValue` before AES-256-CBC decryption and returns
`Error::MacMismatch { kid }` when a MAC fails.

**Key-to-KID binding.** `ValueMAC` covers `CipherValue` only, never the KID,
so two keys can be swapped between KIDs undetected. This crate records
`ds:Signature` but does not verify XML signatures (#4972), so every document's
binding is only as trustworthy as the transport or storage the caller attests
to. `decrypt_content_key` therefore requires a `TrustedTransport` value for
every document, signed or not; a recorded signature changes nothing. A
`PlainValue` key in a document that also carries `DeliveryData` is refused with
`Error::PlainValueWithDeliveryData`. There is no AES-MAC-key-under-document-key
fallback.

## Test oracle

Tests parse every DASH-IF published test vector through `test-fixtures::private`
and assert counts, system ids and decrypted key values against the upstream
`test-vectors/Readme.md` and `PROVENANCE.md` — an independent published oracle,
not this crate's own serializer. `Invalid_Bad*Signature` vectors load with
signatures recorded; `Invalid_WrongMac` loads and fails decryption with
`MacMismatch` naming the exact published kid
`5ad2b739-4f46-48df-9a44-aab8c35abf71`, using the untouched vector with the
real Cert1 document and MAC keys unwrapped by openssl. The API is all-or-nothing:
the first bad MAC stops the call; the isolation test appends a cloned key with a
corrected MAC (computed with openssl as an independent oracle) and shows the
remaining key decrypts after removing the bad one. Clear `PlainValue`-only
documents pass `None` instead of keys and an explicit transport attestation.
Tests run whenever openssl and xmllint
are installed; missing binaries skip loudly, and `REQUIRE_OPENSSL=1`,
`REQUIRE_XMLLINT=1` or `REQUIRE_PRIVATE_FIXTURES=1` make absence a hard failure.
The OpenSSL test obtains document and MAC keys with `openssl pkcs12` and
`openssl pkeyutl -decrypt -pkeyopt rsa_padding_mode:oaep` from `Cert1.pfx` and
proves all four published base64 key values. A second gate validates every
writer output against the workspace XSD with `xmllint`, loaded through
`test_fixtures::spec`.
`Profile::Device` has its own intermediate limits (2,048 keys, 512 DRM systems,
8 recipients) rather than sharing the server preset.

Secret key material is redacted in `Debug` and zeroized on drop on a best-effort
basis: `KeyBytes::as_bytes` lends a borrow, so bytes copied out by a caller
cannot be wiped by this crate.

## Examples

- `cargo run -p broadcast-cpix --example read_keys [-- <cpix.xml>]`: read a CPIX
  document (or a built-in one) under explicit limits and list its content keys.
- `cargo run -p broadcast-cpix --example build_request`: build a CPIX request
  for a key server from typed values and write it.

## License

MIT OR Apache-2.0, as the workspace.
