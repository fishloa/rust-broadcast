# broadcast-cpix

DASH-IF CPIX 2.3 document model, reader, canonical writer and content-key
decryptor. `std` only.

## Install

```toml
[dependencies]
broadcast-cpix = { version = "0.1.0", path = "broadcast-cpix" }
```

## Coverage

| CPIX 2.3 structure | Spec | Modelled |
|---|---|---|
| `CPIX` root attributes and six lists | §5.2.1 | yes |
| `DeliveryDataList`/`DeliveryData`, X509 cert, document key, MACMethod | §5.2.2–5.2.3, §6.1 | yes |
| `ContentKeyList`/`ContentKey` (kid, IV, hierarchy, CENC scheme, Plain/Encrypted + MAC) | §5.2.4–5.2.5 | yes |
| `DRMSystemList`/`DRMSystem` (PSSH, ContentProtection, URIExtXKey, HLS, Smooth, HDS) | §5.2.6–5.2.8 | yes |
| `ContentKeyPeriodList` (index or start/end `xs:dateTime`) | §5.2.9–5.2.10 | yes |
| Usage rules and all five filter types | §5.2.11–5.2.13 | yes |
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
`Profile::Embedded`/`Profile::Server` are preset selectors, not CPIX spec
enums, so they intentionally have no `name()`/`Display`
(guard-facing note for whoever wires the label guard).

Output differences from input are deliberate: comments are dropped, attribute
order is normalised, prefixes are fixed (`cpix`, `pskc`, `enc`, `ds`), whitespace
is canonicalised, empty elements use the self-closing form, UTF-16 input is
emitted as UTF-8, and every `ds:Signature` is dropped. The writer builds only
from typed fields; it never echoes source bytes.

## Decryption

The caller supplies the 256-bit document key and, for the published DASH-IF
vectors, the MAC key already unwrapped from `DeliveryData/MACMethod/Key` with
the recipient's RSA private key outside this crate — there is no RSA dependency.
`crypto::decrypt_content_key(doc, index, &document_key, Some(&mac_key))`
verifies HMAC-SHA512 over each `CipherValue` before AES-256-CBC decryption and
returns `Error::MacMismatch { kid }` when a MAC fails. Clear `PlainValue` keys
are returned as-is. Pass `None` only for documents carrying an AES-256-CBC,
IV-prefixed MAC key under the document key; the ciphertext itself is never
used as an HMAC key.

## Test oracle

Tests parse every DASH-IF published test vector through `test-fixtures::private`
and assert counts, system ids and decrypted key values against the upstream
`test-vectors/Readme.md` and `PROVENANCE.md` — an independent published oracle,
not this crate's own serializer. `Invalid_Bad*Signature` vectors load with
signatures recorded; `Invalid_WrongMac` loads and fails decryption with
`MacMismatch` naming the key id. The OpenSSL-gated test obtains document and
MAC keys with `openssl pkcs12` and `openssl pkeyutl -decrypt
-pkeyopt rsa_padding_mode:oaep` from `Cert1.pfx` and proves all four published
base64 key values; it skips loudly unless `REQUIRE_OPENSSL=1`.

## License

MIT OR Apache-2.0, as the workspace.
