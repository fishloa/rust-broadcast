# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.11.1] - 2027-01-01
### Changed

- Documentation: the standards table says what of each standard can be used, whether it is read or written, and what is still missing (#5269).

## [0.11.0] - 2026-12-08

### Changed
- Now depends on `mpeg-ts` 0.12 (was 0.11), matching the rest of the 2026-12-08 release. Older releases of this crate stay on the previous lines and clash with that release's crates. No API change of its own.

## [0.10.0] - 2026-12-04
### Breaking

- `ControlWord` keeps its bytes private (key material): build it with `ControlWord::from_bytes(bytes)` or `From<[u8; KEY_LEN]>`; the tuple constructor `ControlWord(bytes)` is gone. `Debug` still prints no bytes.
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.

### Added

- `KEY_LEN`, the control-word length that appears in `ControlWord`'s public tuple field and in `ControlWord::from_bytes`, so callers can name the array length instead of writing `8`.

### Changed

- the TS payload offset comes from `mpeg_ts::ts::payload_range` instead of a second adaptation-field walk (#4409).

## [0.9.0] - 2026-11-22
### Breaking

- Builds against `mpeg-ts` 0.10 (transitively `broadcast-common` 14, the `jiff` 1.0 epoch). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2) whatever its own API diff, so this release is a major-class bump; consumers must resolve a single copy of each at the jiff 1.0 epoch.

### Changed

- Internal: the `rand` dev-dependency is dropped (#3972, #4025); no consumer-visible change.

### Tests
- Pin the zeroize-on-drop guarantee for all five key-bearing types (round-key schedules, control word, both stream ciphers), so a removed `Drop` no longer passes the suite (#3206).
- Pin the `KeyParity` labels and `Display` output (#3207).

## [0.8.0] - 2026-11-15

### Changed
- Dependency/epoch bump only (follows mpeg-ts); no functional change.

## [0.7.0] - 2026-11-14
### Changed
- Major-class release for epoch purity only: no API or behaviour change in this crate; its sibling dependencies move to new caret epochs.

### Dependencies
- Sibling dependencies move to new caret epochs: `mpeg-ts` 0.7 -> 0.8.

## [0.6.0] - 2026-11-08
### Removed
- BREAKING: `Error::BufferTooShort`, never constructed: the packet APIs take a fixed 188-byte array, so no input can be short (#1726).

## [0.5.0] - 2026-11-07
### Changed
- Error enums derive `Clone`, `PartialEq` and `Eq` wherever every field allows it (c6 C6-14).
- The crate-root docs are the README (`#![doc = include_str!("../README.md")]`) instead of a hand-synced `//!` copy (c3 DOC1).
- Dev-dependency `rand` 0.9 -> 0.10 (bitsliced differential test only; not in public API).
### Dependencies
- Sibling crates move to a new epoch in this release wave: `mpeg-ts` 0.6 -> 0.7. The `Cargo.toml` requirements name the new versions; no other manifest change.

## [0.4.0] - 2026-10-17
### Documentation
- README and crate-root docs rewritten to the workspace documentation standard: what the crate does and does not do, a standards-supported table (edition, scope, status), feature flags, a doctested quick start, and related crates.

### Changed (BREAKING: epoch — requires mpeg-ts 0.6)
- Builds against new caret epochs of workspace siblings (`mpeg-ts` 0.5 -> 0.6). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2), whatever its own API diff.

### Security (secrets and identity handling, #1142)

- `ControlWord` equality now uses `subtle::ConstantTimeEq` instead of a hand-written XOR fold (new `subtle` dependency); new `tests/secret_debug_guard.rs`.

## [0.3.1] - 2026-10-11
### Changed
- Zeroing of control-word-derived state now delegates to the `zeroize` crate (no_std) instead of a hand-rolled `write_volatile` loop; behaviour and public API unchanged.

## [0.3.0] - 2026-10-05

### Security
Security fix. Upgrade if a `ControlWord`'s lifetime in memory matters to your threat
model (e.g. the process handles multiple subscribers' keys, or memory can be inspected after a
crash/core dump).

### Changed (breaking)
- `ControlWord` no longer implements `Copy` (`Clone` is kept). A `Copy` value can be duplicated
  on the stack without the type's `Drop` zeroing every copy, so a caller can no longer rely on
  the compiler to hand out implicit duplicates — clone explicitly where a second owned value is
  needed. Every in-crate call site (lib, tests, examples, benches) already borrowed `&ControlWord`
  or used a single owned value, so this needed no call-site changes beyond the type definition.
- `ControlWord::expand_block`/`expand_stream` are now `pub(crate)` (they were previously public
  and returned the raw key schedule/stream seed derived from the control word — a second,
  unaudited way to hand out key material). Nothing outside the crate referenced either method.

- `ts::scramble_ts_packet`/`ts::descramble_ts_packet` take a new
  `ts::KeyParity` (`Even`/`Odd`) parameter naming which control word `cw`
  is. `scramble_ts_packet` now rejects a packet whose
  `transport_scrambling_control` is not already `00` with
  `Error::AlreadyScrambled` instead of blindly re-scrambling it and always
  stamping `10` (even). `descramble_ts_packet` is now a no-op (`Ok(())`,
  payload untouched) on an already-clear (`00`) packet instead of running
  the cipher over it, and rejects a parity mismatch against the packet's
  actual TSC bits with `Error::ParityMismatch` instead of silently
  descrambling with the wrong control word (#1093).
- `Error` gained `NoPayload` (adaptation-field-only / no-room-for-payload
  packets) and the above `AlreadyScrambled`/`ParityMismatch` variants.
  `ts_payload_mut`'s internal "no payload present" cases now report
  `NoPayload` rather than a fabricated `BufferTooShort` — the 188-byte
  buffer was never short; there was simply no payload to (de)scramble
  (#1093).
- Dropped the unused `broadcast-common` dependency (never referenced in
  source), so this crate no longer tracks its epoch (#1093).

### Fixed
- `ControlWord`'s `Debug` impl is now hand-written and prints a redacted placeholder instead of
  the control word's bytes.
- `ControlWord` now zeroes its 8 bytes on `Drop` (via a per-byte volatile write plus a compiler
  fence), so a dropped value does not linger readable in freed memory.
- `ControlWord`'s `PartialEq` now folds XOR over all 8 bytes instead of a derived,
  short-circuiting byte-at-a-time comparison.
- Every type that holds control-word-derived cipher state (`BlockCipher`, `StreamCipher`, and the
  bitsliced `BitslicedBlock`/`BitslicedStream`) now zeroes that state on `Drop`, the same way
  `ControlWord` itself does. The expanded key schedule/stream seed `scramble`/`descramble` and the
  bitsliced batch functions hold in local variables before handing them to those types is now
  wrapped in a small zeroizing newtype too, so the local copy is cleared as well.

## [0.2.0] - 2026-08-11

### Changed
- `ts::ts_payload_mut` now decodes `adaptation_field_control` via
  `mpeg_ts::ts::TsHeader::parse` (a new dependency on `mpeg-ts`) instead of
  hand-rolling the same AFC bit decode — a duplication-audit finding.
  Magic-number `188`/`0x3f`/`0x80` replaced with named,
  spec-cited constants (`mpeg_ts::ts::TS_PACKET_SIZE`/`SCRAMBLING_MASK` plus
  a local `TSC_EVEN_KEY`). The payload byte-offset computation and the
  `&mut` slicing itself stay hand-rolled, with a comment explaining why:
  `mpeg_ts::ts::TsPacket` only exposes an immutable `payload: &[u8]`, and
  CSA (de)scrambling needs to write back into the caller's own buffer.
  Identical behaviour; no public API change.
- MSRV raised to **1.95.0** (issue #949). This removes the workspace's MSRV
  split: `webrtc-runtime`'s optional `media` feature needed rustc 1.88 (via
  `rcgen`), which had grown a dedicated CI job, six `--exclude` lanes and a
  guard script to contain. Adopting let-chains and `is_multiple_of` where the
  1.95 lints require them; no functional or API change.

## [0.1.2] - 2026-08-08

`0.1.1` was never separately published (no such version exists on crates.io,
no `dvb-csa-v0.1.1` tag) — its doc-accuracy fix is folded into this release
below, alongside the new bitsliced feature.

### Fixed
- **Documentation corrected — the published 0.1.0 advertised two things that
  do not exist.** No code or behaviour change; the cipher is unaffected.
  - The crates.io `description` claimed "a bitsliced fast path", and the
    crate-root docs described a `bitsliced` feature "differentially tested
    against the scalar reference". There is no such feature and no such code.
    Both claims removed; the docs now say a bitsliced path is unimplemented.
  - The crate-root docs listed a **TSDuck** scrambled-capture oracle as part
    of "the gate". The fixture is committed but the control word it was
    scrambled with was never recorded, so it cannot be decrypted and no test
    references it. The claim is removed and the situation is now recorded in
    `../fixtures/csa/PROVENANCE.md`, including how to make it a real oracle.
  - The remaining oracle — byte-exact known-answer vectors from libdvbcsa
    1.1.0, in `tests/golden_vectors.rs` — is genuine and unchanged.

### Added
- **`bitsliced` feature — a real bitsliced fast path**, restoring (and now
  earning) the claim the documentation fix above had to strip. Off by
  default; purely additive, so no existing API changes and nothing breaks.
  - `dvb_csa::bitsliced::{scramble_batch, descramble_batch, LANES}` process up
    to `LANES` (64) **independent payloads** per pass, transposing the data and
    evaluating the cipher as a branch-free boolean circuit so every gate acts
    on all 64 lanes at once.
  - **The unit of parallelism is the payload, not the block** — deliberately.
    Scrambling's block cipher is a reverse CBC (`C[i] = E(P[i] ^ C[i+1])`) and
    the stream cipher is a chained LFSR; both are strictly sequential within
    one payload. Only descrambling's block half (`P[i] = D(C[i]) ^ C[i+1]`) is
    independent per block, and the stream cipher — the sequential part — is
    ~2/3 of the work. So there is no bitsliced single-payload entry point: for
    one payload there is nothing worth slicing.
  - Measured on an Apple M2 Ultra (rustc 1.86.0), 64 x 184-byte TS payloads:
    scramble **15.7 -> 91.3 MiB/s (5.8x)**, descramble **15.1 -> 99.8 MiB/s
    (6.6x)**. `benches/throughput.rs` now runs both paths over the same batch.
  - `no_std`: the fast path allocates nothing and uses no `std`.
  - Circuits are generated by `tools/gen_circuits.py` from `src/tables.rs` —
    the tables stay the single source of truth. The generator synthesises each
    table as the cheaper of a shared ROBDD or an algebraic normal form (block
    S-box 402 gates, the seven stream S-boxes 153, `STREAM_CDEF` 58), and
    proves the linear tables linear rather than assuming it: `PERM` is a bit
    permutation and so costs nothing bitsliced, and the S-box index selection,
    `csa_stream_b_sel` and `STREAM_OUT` reduce to XOR trees.
  - Three independent correctness gates: every generated circuit is checked
    against its source table over its **entire** input domain
    (`src/bitsliced/circuit_tests.rs`); `tests/bitsliced_differential.rs`
    requires byte-identical agreement with the scalar path over randomised
    payloads, batch sizes straddling `LANES`, and lengths covering the
    pass-through (<8 B), single-block, non-multiple-of-8 and long cases, in
    both directions; and `tests/golden_vectors.rs` now drives the libdvbcsa
    known-answer vectors through the batch path too — each planted in a
    different lane of a batch of unrelated decoys — so the fast path answers
    to the external oracle, not merely to our own scalar code.

## [0.1.0] - 2026-08-07

### Added
- Initial `dvb-csa` crate: pure-Rust DVB Common Scrambling Algorithm (CSA2).
- 56-round block cipher (SPN on 8-byte blocks) with key-permutation schedule.
- LFSR stream cipher with dual 40-bit shift registers and S-box feedback.
- CBC-like chaining combining block + stream ciphers.
- `scramble()` / `descramble()` operating on raw payload bytes.
- `ControlWord` key type with `expand_block()` and `expand_stream()` derivations.
- `ts` module for TS-packet-level scramble/descramble (payload extraction).
- Oracle validation against libdvbcsa 1.1.0: 11 golden vectors (184-byte
  payloads) + 4 inline multi-size vectors (8B, 16B, 32B, 64B).
- Criterion benchmarks for 184-byte scramble/descramble throughput.
- CLI examples: `scramble_file`, `descramble_file`.
- `no_std` support (default); optional `std` feature.
