# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- `DeliveryKeys` carries caller-unwrapped document/MAC keys; decrypt APIs now
  check both algorithm URIs and keep a clear-keys-only document path.
- Typed records for unknown usage-rule filters (namespace URI, local name,
  attributes, children and text) and list `id`/`updateVersion` metadata;
  writer output preserves element/attribute sets and schema validity.
- `zeroize` on drop of `KeyBytes`, `DecryptedKey` and `DeliveryKeys` (best
  effort for borrowed bytes).
- The writer no longer invents `DocumentKey@Algorithm` from the nested
  `EncryptionMethod` when the source omitted it (fuzz-found round-trip break).
- The decrypted content-key buffer (and the scratch it is decrypted in) is
  zeroized on drop, including when decryption fails.

### Changed

- BREAKING: `decrypt_content_key` takes a required `TrustedTransport` value for
  every document. XML signatures are recorded but never verified (#4972), so a
  recorded `ds:Signature` changes nothing and the key-to-KID binding is only as
  trustworthy as the caller-attested transport or storage. A clear `PlainValue`
  key in a document with `DeliveryData` is
  refused with `Error::PlainValueWithDeliveryData`, because `ValueMAC` covers
  only `CipherValue`, not the KID it is filed under. Crate docs and README state
  the key-to-KID binding gap.
- `decrypt_content_key` takes `Option<&DeliveryKeys>`: `None` is only for clear
  `PlainValue`-only documents; `Some` requires both unwrapped keys. The
  `all_content_keys` alias was removed. `ContentKey` equality now includes the
  `explicitIV` legacy-text warning. Count-limit hits return the core `Limit`
  error, and `Device` has its own limit preset.
- Unrecognised usage-rule filters (§5.2.13.1) are recorded whatever their
  namespace, including a CPIX-namespace element §5.2.13 does not define, so
  such a rule is never read as broader. They come from the one bounded XML
  tree (`broadcast_common::xml`, which now keeps namespace URIs), with
  attribute values and text unescaped and written back escaped once by
  quick-xml; names are whatever the XML reader accepts.
- `Profile` is re-exported from `broadcast_core`, `explicitIV` is written as
  base64, or as UUID text when it was read in that legacy form (flagged on parse), and the key-server example
  emits key ids and signalling without fabricated key data.

- Initial `broadcast-cpix` crate: DASH-IF CPIX 2.3 typed document model,
  caller-limited UTF-8/UTF-16 reader, canonical typed writer, recorded XML
  signatures, and AES-256-CBC/HMAC-SHA512 content-key decryption.
- Real-fixture test suite against the published DASH-IF CPIX test vectors and
  an OpenSSL-gated document-key oracle.
