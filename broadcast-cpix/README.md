# broadcast-cpix

[![crates.io](https://img.shields.io/crates/v/broadcast-cpix.svg)](https://crates.io/crates/broadcast-cpix)
[![docs.rs](https://img.shields.io/docsrs/broadcast-cpix)](https://docs.rs/broadcast-cpix)
[![License](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#licence)
[![MSRV](https://img.shields.io/badge/MSRV-1.95.0-blue.svg)](#msrv)

Reads and writes CPIX documents (DASH-IF CPIX 2.3), the XML a packager and a key server exchange to agree on content keys and DRM signalling, and decrypts the content keys such a document carries.

```toml
[dependencies]
broadcast-cpix = "0.1"
```

## Quick start

Read a document that carries one content key, list it, and write it back in canonical form:

```rust
use broadcast_cpix::{Limits, Profile, parse_str};

let limits = Limits::for_profile(Profile::Embedded)
    .with_max_keys(64)
    .with_max_signatures(8);
let xml = r#"<CPIX xmlns="urn:dashif:org:cpix" xmlns:pskc="urn:ietf:params:xml:ns:keyprov:pskc" version="2.3">
  <ContentKeyList>
    <ContentKey kid="bd5adf51-cf04-410f-aac3-ec63a69e929e">
      <Data><pskc:Secret><pskc:PlainValue>3rWoHYasQubO6HbJGrGtLw==</pskc:PlainValue></pskc:Secret></Data>
    </ContentKey>
  </ContentKeyList>
</CPIX>"#;
let doc = parse_str(xml, &limits)?;
assert_eq!(doc.content_keys().len(), 1);
let canonical = doc.to_xml()?;
assert_eq!(doc, parse_str(std::str::from_utf8(&canonical)?, &limits)?);
# Ok::<(), Box<dyn std::error::Error>>(())
```

## What it does

- Models the six CPIX lists (delivery data, content keys, DRM systems, key periods, usage rules with all five filter types, update history) as typed values.
- Reads under caller-supplied `Limits` (there is no `Limits::default()`), accepting UTF-8 with or without a BOM and UTF-16 with a BOM.
- Writes a canonical document built from typed fields only; it never echoes source bytes.
- Decrypts AES-256-CBC content keys with HMAC-SHA512 verification, from document and MAC keys the caller supplies (`crypto::decrypt_content_key`).

Pages: [coverage by clause](https://github.com/fishloa/rust-broadcast/blob/main/broadcast-cpix/docs/COVERAGE.md), [reader and writer](https://github.com/fishloa/rust-broadcast/blob/main/broadcast-cpix/docs/READER-WRITER.md), [decryption and the key-to-KID binding](https://github.com/fishloa/rust-broadcast/blob/main/broadcast-cpix/docs/DECRYPTION.md), [testing](https://github.com/fishloa/rust-broadcast/blob/main/broadcast-cpix/docs/TESTING.md).

## What it does not do

- It never verifies or emits an XML signature (`ds:Signature` is recorded only). Every decryption therefore requires a `TrustedTransport` attestation from the caller.
- It has no RSA dependency: the caller unwraps the document and MAC keys with its own RSA private key.
- It fetches no licence and plays no media.
- Comments, attribute order, prefixes and whitespace of the input are not preserved by the writer.

## Standards

| Standard | Edition | Scope | Status |
|---|---|---|---|
| DASH-IF CPIX (also ETSI TS 103 799) | 2.3 (TS 103 799 V1.1.1) | §5.2 document structure, §6.1 delivery data and key protection | Full for the modelled lists; signatures recorded only. Clause table: [COVERAGE.md](https://github.com/fishloa/rust-broadcast/blob/main/broadcast-cpix/docs/COVERAGE.md) |

## Feature flags

None. The crate is `std` only.

## Examples

`cargo run -p broadcast-cpix --example read_keys [-- <cpix.xml>]` and `cargo run -p broadcast-cpix --example build_request`.

## Related crates

Uses `broadcast-common` (xml, base64) and `broadcast-core`. Its keys feed `transmux`'s CENC stages. [Crate map](https://github.com/fishloa/rust-broadcast/blob/main/docs/CRATES.md).

## MSRV

Rust 1.95.0.

## Licence

MIT OR Apache-2.0, at your option.
