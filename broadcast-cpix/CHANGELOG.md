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

### Changed

- `decrypt_content_key` takes `Option<&DeliveryKeys>`: `None` is only for clear
  `PlainValue`-only documents; `Some` requires both unwrapped keys. The
  `all_content_keys` alias was removed. `ContentKey` equality now includes the
  `explicitIV` legacy-text warning. Count-limit hits return the core `Limit`
  error, and `Device` has its own limit preset.
- `Profile` is re-exported from `broadcast_core`, `explicitIV` is written as
  base64 (legacy vector text is flagged on parse), and the key-server example
  emits key ids and signalling without fabricated key data.

- Initial `broadcast-cpix` crate: DASH-IF CPIX 2.3 typed document model,
  caller-limited UTF-8/UTF-16 reader, canonical typed writer, recorded XML
  signatures, and AES-256-CBC/HMAC-SHA512 content-key decryption.
- Real-fixture test suite against the published DASH-IF CPIX test vectors and
  an OpenSSL-gated document-key oracle.
