# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- Initial `broadcast-cpix` crate: DASH-IF CPIX 2.3 typed document model,
  caller-limited UTF-8/UTF-16 reader, canonical typed writer, recorded XML
  signatures, and AES-256-CBC/HMAC-SHA512 content-key decryption.
- Real-fixture test suite against the published DASH-IF CPIX test vectors and
  an OpenSSL-gated document-key oracle.
