# Changelog

All notable changes to `st377-1` will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.10.1] - 2027-01-01
### Changed

- Documentation: the standards table says what of each standard can be used, whether it is read or written, and what is still missing (#5269).
- Code tables are declared once with `broadcast_core::spec_enum!`, one row per code; no change for users except that `name()` of these enums is now a `const fn`.

## [0.10.0] - 2026-12-04
### Breaking

- The `broadcast_common::klv` re-exports are deleted: `st377_1::{BerLength, KlvItem, collect_klv_items, walk_klv_items, decode_ber_length, encode_ber_length_as, ber_length_size_for}` are imported from `broadcast_common::klv`. The crate keeps `FILL_ITEM_KEY_PREFIX`, `FILL_ITEM_KEY_SUFFIX` and `is_fill_item_key`.
- Follows the broadcast-core 0.1 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
- `LocalSet::parse_prefix`, `PrimerPack::parse_prefix` and
  `RandomIndexPack::parse_prefix` are `broadcast_core::ParsePrefix`
  implementations (bring the trait into scope to call them).
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- The shared error kinds changed under this crate's error type: `OutputBufferTooSmall` (the shared error kind its error type carries) has a `what` field naming the structure being written, and `broadcast_core::len::need_out` takes it.
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.

### Added

- `UL_LEN`, `PACKAGE_ID_LEN`, `U16_LEN` and `UID_BATCH_HEADER_LEN`: the fixed wire widths named in this crate's public array-typed fields and functions (§4.2/§4.3).

### Changed

- Every wire field is read (and written) through the checked
  `broadcast_core::wire` family (`Reader`, `Writer`, `field`) instead of the
  panicking `*_at` readers; accepted input and error values are
  unchanged (owner decision Q5).
- Tests call `KlvItem::parse_prefix` through `broadcast_core::ParsePrefix`.

## [0.9.0] - 2026-11-22
### Breaking

- Builds against `broadcast-common` 14 (its `jiff` 1.0 epoch). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2) whatever its own API diff, so this release is a major-class bump; a consumer must resolve a single `broadcast-common` 14, and any `jiff` instant it shares with this crate is a jiff 1.x type.

### Tests
- Pin equality sensitivity for every hand-written `PartialEq` (10 types): a value differing in one field must compare unequal, so an `eq -> true` or `&& -> ||` replacement cannot pass the suite (#3214).
- Pin the Partition Pack key segments, fixed-field offsets, truncation safety, serialized length and parsed-batch reuse rule (#3215).
- Pin the Random Index Pack key and trailing length, the two independent Primer header checks, the KLV-adjacent Fill-key discrimination and the exact 65535-byte two-byte local-length ceiling (#3216).
- Pin `UlBytes`/`StrongRef` conversions and `Display`, `Auid::is_ul`, `UidBatch::with_header`, the serde 32-byte UMID decoder, and the ItemLengthMode/PartitionStatus/OP1a labels (#3217).

## [0.8.0] - 2026-11-15
### Changed
- BREAKING: `UlBytes` and `StrongRef` are distinct newtypes over `[u8; 16]` instead of type aliases (ST 377-1 §4.2/§5.4.4). A UL key, a Strong Reference and an `Auid` share one wire form, so as aliases the compiler could not tell a reference target from a key it was passed for; every typed field keeps the same bytes on the wire (`From<[u8; 16]>`/`From<UlBytes> for [u8; 16]`, `as_bytes()` convert). `Auid` is now transparent over `UlBytes` (#2772).
- The `panic_idioms` workspace guard now covers this crate; the `MxfTimestamp`/`Rational`/`ProductVersion` serializers that wrote an exactly-sized buffer with `.expect("fixed-size buffer")` now discard the provably-infallible result (#2773).
- BREAKING: `PrimerPack::entries` is now `Vec<LocalTagEntry>` — the named `LocalTagEntry { tag: u16, uid: UlBytes }` struct (ST 377-1 Table 15) replaces the anonymous `(u16, UlBytes)` tuple, so an entry's fields are named instead of positional (#2770).
### Fixed
- Counts and lengths are range-checked before they are written, instead of being narrowed with `as u32` (#2758): the Random Index Pack's trailing overall Length and the Primer Pack's entry count now go through `broadcast_common::len::fit_u32` and report `Error::FieldOverflow` when over range, rather than silently wrapping to a different value (and a different on-wire length).
- A Primer Pack's duplicate-tag/duplicate-UL check sorts each dimension instead of running a nested loop over the untrusted entry count (#2758): a crafted ~1.2 MB Primer (65 536 distinct tags, duplicate last) cost ~2e9 comparisons before the duplicate was reported.
- A typed Set parsed from a real file reproduces that encoder's own 8-byte Batch/Array header on serialize instead of this crate's canonical one (#2759). Measured on the real OP1a fixture: its empty `EssenceContainers` Batch carries `item_len = 0` (inside both the Partition Pack value and the typed `Preface`), which the old serializer rewrote as `item_len = 16`, so parse -> serialize was not byte-identical.

### Added
- `UidBatch` (re-exported at the crate root): a Batch/Array of 16-byte ULs with the header it was parsed with, `items()`, `header()`, `with_header()`, `parse()` and `serialize()`.

### Breaking
- `serialize_uid_batch` returns `Result<Vec<u8>>` instead of `Vec<u8>`: a Batch/Array of 16-byte ULs whose count exceeds `u32::MAX` is reported as `Error::FieldOverflow` rather than written with a wrapped count.
- `Error` gains `FieldOverflow(broadcast_common::len::FieldOverflow)`.
- `PartitionPack`, `Preface`, `ContentStorage`, `MaterialPackage`, `SourcePackage` and `Sequence` gain an `*_batch: Option<UidBatch>` field per UL Batch property (`essence_containers_batch`, `identifications_batch`, `dm_schemes_batch`, `packages_batch`, `essence_container_data_batch`, `tracks_batch`, `structural_components_batch`). Fill it with `None` for a freshly built value. `PartialEq` compares a Batch header only when both sides retain one, so a freshly built Set still equals the same Set parsed from a file.
- `parse_uid_batch` is replaced by `UidBatch::parse`, which returns the parsed Batch (header included) rather than only its elements. `serialize_uid_batch` is unchanged.

## [0.7.0] - 2026-11-14
### Breaking
- `Error`'s BER/KLV variants (`BerIndefiniteLength`, `BerLengthTooLong`, `FixedBerLengthTooSmall`) are removed; every BER/KLV failure is now `Error::Klv(broadcast_common::klv::KlvError)`, which carries the same cases. Match on `Error::Klv(..)` instead.

### Changed
- The KLV triplet and BER length codec are `broadcast_common::klv`'s (#2341). The crate root re-exports `st377_1::{BerLength, KlvItem, walk_klv_items, collect_klv_items, ber_length_size_for, decode_ber_length, encode_ber_length_as}`; the `ber` and `klv` modules themselves stay private, so `st377_1::ber::…` and `st377_1::klv::…` do not resolve. `st377_1::BerLength` now names `broadcast_common::klv::BerLength` (this crate's original type is gone; both paths resolve to the same type). The canonical minimal-form pair `ber_length_size` / `encode_ber_length` is not re-exported here: every MXF length token goes through the width-preserving `ber_length_size_for` / `encode_ber_length_as`. The Fill-item key helpers (`FILL_ITEM_KEY_PREFIX`, `FILL_ITEM_KEY_SUFFIX`, `is_fill_item_key`) stay at the crate root.

### Dependencies
- Sibling dependencies move to new caret epochs: `broadcast-common` 11 -> 12.

## [0.6.0] - 2026-11-07
### Fixed
- Serializers report a too-small output buffer as the new `Error::OutputBufferTooSmall { need, have }` (with `From<broadcast_common::len::OutputBufferTooSmall>`) instead of the input-side `Error::BufferTooShort` (c6 C6-02).
### Removed
- BREAKING: Unused public items, with no use in the workspace beyond their own unit tests: `as_ul_bytes`, `from_ul`.
- BREAKING: `Error::InvalidKeyLength`: never constructed; a short buffer is reported as `BufferTooShort`.
### Changed
- Length pre-checks go through `broadcast_common::len::{need_in, need_out}`; the error values are unchanged (c3 S1).
- The crate-root docs are the README (`#![doc = include_str!("../README.md")]`) instead of a hand-synced `//!` copy (c3 DOC1).
- BREAKING: error variants `BufferTooShort`, `OutputBufferTooSmall` now wrap `broadcast_common::error` types (tuple variants). Hand-written `From` impls removed; messages follow the common wording.
### Added
- `From<broadcast_common::len::BufferTooShort>` and `From<broadcast_common::len::OutputBufferTooSmall>` for the crate error type, producing the identical existing variants (c3 S1).
### Dependencies
- Sibling crates move to a new epoch in this release wave: `broadcast-common` 10 -> 11. The `Cargo.toml` requirements name the new versions; no other manifest change.

## [0.5.0] - 2026-10-17
### Documentation
- README and crate-root docs restructured: what it does / does not, standards-supported table, explicit typed-vs-identified-only Set lists, feature table; README quick start fixed to include the `len_size` field so it matches the compiled doctest.

### Changed (BREAKING: epoch — requires broadcast-common 10)
- Builds against new caret epochs of workspace siblings (`broadcast-common` 9 -> 10). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2), whatever its own API diff. `Serialize::to_bytes` was removed (use `try_to_bytes`); consumers must resolve a single `broadcast-common` 10.

## [0.4.0] - 2026-10-05
### Changed (breaking)
- **#1108 (MX-W3)**: `Preface::identifications` is now `Option<Vec<UlBytes>>`
  (was `Vec<UlBytes>`) — `None` when the Identifications property (`0x3B06`)
  was absent on parse, distinct from `Some(vec![])` (present, empty Batch).
  Previously both collapsed to an empty `Vec`, so `serialize_into` always
  re-emitted the property even when the source document never had it,
  breaking the round-trip on real files that omit this encoder-required-
  but-decoder-tolerant ("E/req", Annex A.2) property.
- **`KlvItem`, `PartitionPack`, `PrimerPack`, `RandomIndexPack`, `LocalSet`
  and `LocalSetItem` now round-trip byte-identically, including a
  non-minimal (fixed-width long-form) BER length token** (issue #1047 /
  audit MX-C1). Previously every serializer here always re-emitted the
  canonical *minimal* BER length form on `serialize_into`, even when the
  original file used a longer, fixed-width one — `private/specs-verified/smpte/st377-1/st377-1.md` §6.3.4
  permits any valid form, and real encoders routinely use a fixed width so
  a pack can be rewritten in place (e.g. Open -> Closed) without shifting
  every later absolute offset. Measured directly against the crate's real
  `ffmpeg`-muxed fixture: **all 25** of its Partition Packs and 2 of its 27
  Header Metadata Sets use a non-minimal length token; none of them
  reproduced their original bytes on reserialize before this fix, and all
  of them do now.
  - Each of these six types gained a new public `len_size: BerLength`
    field, recording the on-wire length-field width found on parse
    (`BerLength::Fixed(width)`) or defaulting to `BerLength::Minimal` (the
    old canonical behaviour) for a freshly built value — so existing code
    that only ever builds values programmatically sees no behaviour
    change, but any exhaustive struct-literal construction of these types
    needs the new field (`PartitionPack` has no `Default`, so it
    must be given explicitly; the other five can use `..Default::default()`).
  - `PartialEq`/`Eq` for all six types now compare every field EXCEPT
    `len_size`, which is a serialization-*form* preference, not part of a
    value's logical identity — so the project's "parse -> serialize ->
    parse gives an equal value" round-trip convention stays meaningful (a
    freshly-built `Minimal` value and the same value reparsed, which always
    carries the concrete `Fixed` width it found, still compare equal).
  - New public `BerLength` enum (the `ber::{ber_length_size_for,
    encode_ber_length_as}` helpers behind it are in a private module, not
    public API); new `Error::FixedBerLengthTooSmall` (only reachable by
    constructing/mutating a value into an inconsistent state, never by
    re-serializing a value as parsed).
  - `tests/fixture_real_op1a.rs`'s round-trip assertions now compare
    against the item's TRUE original bytes at its offset, not against
    `KlvItem::to_bytes()`'s own (previously always re-canonicalized)
    output — the prior baseline could never disagree with a further
    re-canonicalization, so it never actually exercised this bug. A new
    `real_fixture_non_minimal_ber_lengths_round_trip_byte_identically` test
    quantifies and verifies the fix directly.

- `op1a::Op1aQualifier`'s bit remap (see Fixed) is also a behaviour change:
  `Op1aQualifier::default().to_byte()` is now `0x01` (was `0x00`, the
  always-set marker bit is now included), and the `with_*` setters/getters
  for `external_essence`/`non_streamable`/`multi_track` now use bits
  1/2/3 instead of 0/1/2 (#1048).

### Changed
- The `Serialize` skeleton (`finish_owned_set` + `serialize_owned_set` /
  `owned_set_serialized_len` with the Set's `StructuralSetKind`) that was
  copy-pasted into thirteen typed Sets (`ContentStorage`,
  `EssenceContainerData`, `FillerComponent`, `Identification`, `Preface`,
  `Sequence`, `SourceClip`, `TimecodeComponent`, `MaterialPackage`,
  `SourcePackage`, `TimelineTrack`, `EventTrack`, `StaticTrack`) is now one
  internal `declare_set_serialize!(Type, Kind)` line each (audit
  r13-MX-W5, #1113). No behaviour or API change; every round-trip and
  real-fixture test is unchanged and green. r13-MX-O1/O2 (the owned item
  list built by both `serialized_len` and `serialize_into`; one heap copy per
  fixed-size property) are not done: file-header metadata parsed once, no
  measured hot path, and fixing either needs a different item value type
  across all thirteen Sets.

### Fixed
- `ber::encode_ber_length_as` with a hand-built `BerLength::Fixed(n)`, `n > 9`,
  underflowed `8 - following` and panicked on the slice; it now returns
  `Error::BerLengthTooLong` (widths `2..=9` are the only valid long forms).
  The doc comment also now names the error actually returned for a length
  that does not fit the fixed width (`Error::FixedBerLengthTooSmall`)
  (release audit).
- **#1108 (MX-W1)**: `partition.rs`/`primer.rs`/`random_index_pack.rs`/
  `local_set.rs` narrowed a 64-bit BER/batch length to `usize` with a bare
  `as usize`, which silently truncates on a 32-bit target instead of
  rejecting an over-range value (`klv.rs`/`local_set.rs` already did this
  correctly with `usize::try_from`; these four call sites now match).
  Separately, `primer.rs` and `types.rs::parse_uid_batch` computed
  `count as usize * <entry size>` to validate a Batch/Primer header — which
  also wraps on a 32-bit target for a large enough `count`, and could then
  abort the process at `Vec::with_capacity(count as usize)` on a spuriously
  "matching" but bogus count; both now use `checked_mul` and size the
  allocation from the already-bounded body length, never the untrusted count.
- **#1108 (MX-W2)**: `LocalSet::parse_prefix` now rejects a Set with a
  duplicate local tag (§9.3 forbids this) instead of silently accepting it
  — every typed Set's accessors took the first match, and the duplicate's
  tag being "known" excluded it from the `dark` catch-all too, so its value
  vanished on every round-trip.
- **#1108 (MX-W4)**: `PrimerPack::parse` now rejects a duplicate local tag,
  or two different local tags mapping to the same UL/UUID — `resolve_ul`/
  `resolve_tag`'s linear scan silently returned the first match on either.
- **#1108 (MX-W6)**: `LocalSet::serialize_into` now rejects a key whose byte
  6 (registry designator) isn't a valid `ItemLengthMode` value, instead of
  falling back to `TwoByte` mode and producing bytes that `parse` (via
  `is_local_set_key`) would then reject — serialize used to accept what
  parse couldn't read back.
- `op1a::Op1aQualifier`'s byte-15 bit mapping was off by one against SMPTE
  ST 378M §6.4: bit 0 is an always-set marker (every real encoder sets it),
  not a semantic flag, so `external_essence`/`non_streamable`/`multi_track`
  are bits 1/2/3 (`0x02`/`0x04`/`0x08`), not 0/1/2. Verified against the
  crate's own real `ffmpeg`-muxed fixture: its qualifier byte `0x09` (marker
  + multi-track, matching its actual one-Essence-Container two-track
  layout) was previously decoded as external-essence + single-track — both
  wrong (issue #1048).

## [0.3.0] - 2026-08-11

### Changed
- MSRV raised to **1.95.0** (issue #949). This removes the workspace's MSRV
  split: `webrtc-runtime`'s optional `media` feature needed rustc 1.88 (via
  `rcgen`), which had grown a dedicated CI job, six `--exclude` lanes and a
  guard script to contain. Adopting let-chains and `is_multiple_of` where the
  1.95 lints require them; no functional or API change.

## [0.2.1] - 2026-08-08

### Added
- OP1a ("single item, single package") structural metadata (issue #921):
  `MaterialPackage`/`SourcePackage` (Annex E §E.1-E.2), `TimelineTrack`/
  `EventTrack`/`StaticTrack` (B.12-B.14), `Sequence` (B.9), `SourceClip`
  (B.10), `TimecodeComponent` (B.17), `FillerComponent` (B.11), plus the
  `op1a` module (SMPTE ST 378M Operational Pattern UL identification and
  qualifier-bit helpers). `types::StrongRef` (an alias documenting a Local
  Set's UUID-to-another-Set reference role) and `types::Rational` (the
  8-byte Edit-Rate/Sample-Rate compound type) support the new Sets. Purely
  additive — no existing public type or signature changed, hence a patch
  release rather than the minor bump this workspace otherwise treats as its
  breaking axis for 0.x crates.
- `tests/non_exhaustive_coverage.rs` drift guard (issue #806). No public API
  or behaviour change.

### Fixed
- `tests/fixture_real_op1a.rs` (issue #937): the real-fixture round-trip
  test previously routed every Header Metadata Set through
  `if let Ok(set) = LocalSet::parse(&klv)` with **no `else`**, silently
  discarding any parse failure — so the new OP1a typed parsers added above
  had *zero* real-world byte validation despite the fixture already having
  every Set they model. Rewritten to assert on every branch (a local-set
  key that fails to parse, or a typed parser that fails or loses data
  across a round-trip, now fails the test loudly, naming the item and key)
  and to additionally dispatch every Header Metadata Set to its typed
  struct by `StructuralSetKind`, not just the generic `LocalSet` passthrough
  the previous version exercised exclusively.
- `parse_uid_batch` rejected a real encoder's empty Batch/Array (§4.3):
  discovered by the test fix above, `ffmpeg`'s OP1a Preface `DMSchemes`
  property is `count=0, item_len=0`, but this crate required `item_len=16`
  unconditionally, rejecting it as `InvalidBatchHeader` even though
  `item_len` only describes an *element's* size and is meaningless when
  there are no elements. Now validates `item_len` against 16 only when
  `count > 0`; this crate's own `serialize_uid_batch` continues to emit the
  canonical `item_len=16` regardless of count.

### Documented
- README, crate-root docs, and `private/specs-verified/smpte/st377-1/st378-op1a.md` now describe the OP1a
  additions above (they previously said Packages/Tracks/Sequences were
  "identified but generic … not individually decoded" — no longer true) and
  state plainly that OP1a support is **structural-metadata-only**: this
  crate has no typed `EssenceDescriptor` (`SourcePackage::descriptor` is an
  unresolvable `StrongRef`) and no file assembler (nothing computes
  Partition byte offsets, `HeaderByteCount`/`IndexByteCount`, or a real
  `RandomIndexPack`), so a complete, playable OP1a file cannot be built or
  fully parsed by this crate. Also documents that this crate's typed
  Header-Metadata-Set round-trip is a value round-trip (parse -> serialize
  -> parse gives an equal value), not a byte-for-byte match against an
  arbitrary encoder's original bytes — Local Sets are unordered `{tag,
  value}` bags (§9.3), and the real fixture's `Identification` Set proves a
  real encoder (`ffmpeg`/`Lavf`) orders optional trailing properties
  differently from this crate's Annex-A.3-declaration-order
  canonicalization. The generic `LocalSet` byte-fidelity round-trip (an
  order-preserving passthrough) remains the true byte-identical gate.

## [0.2.0] - 2026-07-29

### Changed (BREAKING)
- **Requires `broadcast-common` 9** (issue #819). No functional or API change of
  this crate's own.

  Staying on `broadcast-common` 8 was not neutral: this crate's types implement
  `Parse`/`Serialize` from whichever major it links, so a consumer that used it
  alongside a 9-based crate (`transmux` 0.20, `dvb-si` 9, …) got **both majors
  in one graph**, and the trait methods resolved against the wrong one —
  surfacing as `no method named to_bytes found` / `no function named parse
  found` on types that plainly have them, with the compiler pointing at
  `broadcast-common-8.x/src/traits.rs`.

  The 9.0.0 wave originally shipped only the crates needed to publish
  `transmux`/`media-plane`/`multimux`, on the reasoning that everything else
  stayed coherent on its own 8 line. That reasoning was wrong: these crates
  exist to be composed, and the breakage only appears in a consumer that mixes
  them.

## [0.1.1] - 2026-07-13

### Fixed

- Removed `StructuralSetKind::IndexTableSegment`: an adversarial PDF-fidelity
  audit against the real SMPTE ST 377-1:2019 PDF found the variant never
  matched a real on-wire Index Table Segment. Its Key uses a distinct family
  (Table 25, byte 11 = `0x02` "MXF File Structure") from the common Local Set
  Key pattern this enum models (Table 16/17, byte 11 = `0x01`); the removed
  variant's `from_bytes`/`to_bytes` (byte 14/15 = `0x01`/`0x10`) were also
  transposed relative to Table 25's actual fixed bytes (`0x10`/`0x01`). Index
  Table Segments remain out of scope for this crate (they live in the
  Partition's Index Table, not Header Metadata).
- `Preface::parse` no longer hard-requires `Identifications` (`0x3B06`):
  Annex A.2 marks it "E/req" (encoder-required, decoder-tolerant-of-absence),
  not plain "Req" — a real MXF file legitimately omitting it was previously
  rejected with `MissingRequiredProperty`. Now defaults to an empty `Vec` if
  absent on parse.
- `private/specs-verified/smpte/st377-1/st377-1.md`: fixed 4 collapsed 15-byte Key hex-string shorthands
  (Partition Pack, Primer Pack, Local Set common Key, Random Index Pack) each
  missing one of two adjacent `0x01` bytes (Structure Version vs Structure
  Kind); fixed Preface's `Identifications` Req column (`Req` → `E/req`).

## [0.1.0] - 2026-07-12

### Added

- New crate: SMPTE ST 377-1:2019 "Material Exchange Format (MXF) — File
  Format Specification" — the workspace's first file-based-interchange
  crate (every other crate here is live-stream-shaped). Closes #672.
- `KlvItem` — the generic KLV (Key-Length-Value) triplet (§6.3): 16-byte
  Key + BER-encoded Length + Value, the framing primitive every other
  structure in an MXF file rides on. Zero-copy (`value: &'a [u8]`), so
  walking a huge essence-carrying file never copies sample bytes.
  `walk_klv_items`/`collect_klv_items` walk a sequence of them.
- `ber` module (BER length codec, ISO/IEC 8825-1 as constrained by §6.3.4):
  short form (`0x00`-`0x7F`) and long form (up to 8 following length
  bytes), rejecting the reserved "unspecified length" `0x80` token and
  MXF's 9-byte total cap.
- `PartitionPack` — the Header/Body/Footer Partition Pack (§7.1-§7.4,
  Tables 4-8), **fully typed**: `PartitionKind`/`PartitionStatus` (the
  Key's byte 14/15) plus every Table 5 field (KAG size, `ThisPartition`/
  `PreviousPartition`/`FooterPartition` byte offsets, `HeaderByteCount`/
  `IndexByteCount`, `BodySID`/`IndexSID`, Operational Pattern UL, the
  `EssenceContainers` UL batch). Rejects an Open Footer Partition (§7.4.1
  — "Open Footer Partitions are not permitted") on both parse and
  serialize.
- `PrimerPack` — the per-Partition local-tag → UL/UUID lookup table
  (§9.2, Tables 13-15), including `resolve_tag`/`resolve_ul` for
  decoding "dyn" (dynamically-allocated, no fixed static tag) optional
  properties by consulting a real file's own Primer Pack.
- `LocalSet`/`LocalSetItem` — the generic "local set" KLV-lite framing
  (§9.3/§9.6.1) every Header Metadata Set uses: `{local_tag: u16,
  length: u16 | BER, value}` items, with the Set Key's byte 6 selecting
  which length encoding applies (§9.3 Note 1). `StructuralSetKind`
  identifies which Set a given instance is (Table 17's full 27-entry list,
  covering every Set the spec defines, not just the four this crate
  deeply types) plus `Unknown([u8; 2])` for private/dark extensions.
- `Preface`, `Identification`, `ContentStorage`, `EssenceContainerData` —
  the four Root Metadata Sets (Annex A.2-A.5) every real MXF file has,
  decoded field-by-field from their static local tags (Interchange
  Object's `Instance UID`/`Generation UID`/`Object Class` folded into
  each). "dyn"-tagged optional properties with no fixed static tag
  (`ApplicationSchemes`/`IsRIPPresent` on `Preface`; `PrecedingIndexTable`/
  `SingularPartitionUsage`/`FollowingIndexTable`/`IsSparse` on
  `EssenceContainerData`) are preserved byte-for-byte in a `dark`
  catch-all rather than individually typed in this first pass — see
  `private/specs-verified/smpte/st377-1/st377-1.md`'s Scope section for the full typed-vs-generic
  breakdown with citations.
- `RandomIndexPack`/`PartitionLocation` — the optional file-trailer
  Partition index (§12, Tables 29-30): one `{BodySID, ByteOffset}` pair
  per Partition plus the trailing self-describing overall-length field
  (§12.2 Note 2), validated on parse.
- `types` module: `MxfTimestamp` (§4.3 Timestamp), `ProductVersion` +
  `ReleaseType` (§4.3's `major*256+minor` Version Type and 5-field
  ProductVersion, `ReleaseType` carrying the #204 label pair), `Auid`
  (§4.2.1's UL/UUID storage-order-swap distinguishing top bit),
  `PackageId` (opaque 32-byte UMID/Package ID, §4.2 — SMPTE ST 330's own
  internal layout is a separate normative reference, out of scope here),
  `decode_utf16_be`/`encode_utf16_be` (§4.3 String, big-endian UTF-16 via
  `char::decode_utf16`), `parse_uid_batch`/`serialize_uid_batch` (§4.3
  Batch/Array of 16-byte UL/StrongRef elements).
- `private/specs-verified/smpte/st377-1/st377-1.md` — curated transcription of SMPTE ST 377-1:2019
  (fetched directly from `pub.smpte.org`, free per SMPTE's 2026-06-17
  catalog release), including this crate's scope decision in full: what
  is fully typed (the format's own backbone + the four Root Metadata
  Sets) vs. identified-but-generic (every other Header Metadata Set) vs.
  wholly out of scope (Essence Container payload, Index Table contents,
  Operational-Pattern-specific constraints) — each judgment cited against
  the spec section it narrows.
- Spec-derived synthetic fixture (`../fixtures/mxf/st377-1/synthetic_minimal.mxf`,
  `tests/fixture_synthetic.rs`): no real captured `.mxf` file exists
  anywhere in this workspace (this is the first MXF-touching crate here),
  so a minimal valid Header Partition (Primer Pack + all four typed Root
  Metadata Sets) + Body Partition (a KLV Fill item standing in for
  essence, since essence payload is out of scope) + Footer Partition +
  Random Index Pack was assembled by a standalone Python script,
  independent of this crate's own `Serialize`, directly from the spec's
  own tables — documented per `docs/CRATE-ACCEPTANCE.md`'s fallback
  provenance rule (the same precedent as `st12-1`/`rdd29` this session).
  This fixture test caught a real bug during development: an over-loose
  `PartitionPack::is_partition_key` that misidentified the Primer Pack
  and Random Index Pack keys as Partition Pack keys (they share the same
  13-byte "Defined-Length Pack, Set/Pack Registry" prefix, differing only
  in byte 14) — fixed by also checking byte 14 is a valid `PartitionKind`.
- Two runnable examples: `parse_partition` (build a Header Partition
  Pack from typed fields, serialize, parse back, and inspect its
  Operational Pattern/Essence Container inventory) and `build_preface`
  (build a `Preface` Set from typed fields, serialize, and parse back).
- `#![no_std]` (via `#![cfg_attr(not(feature = "std"), no_std)]`) +
  `alloc`; builds standalone with `--no-default-features` and on a
  bare-metal (`thumbv7em-none-eabi`) target.
- `serde` support (`Serialize`/`Deserialize` derives) behind the `serde`
  feature.
- `tests/label_coverage.rs` — the workspace's issue #204 label-convention
  drift-guard (`PartitionKind`, `PartitionStatus`, `ItemLengthMode`,
  `ReleaseType` via `impl_spec_display!`; `StructuralSetKind` via a
  hand-written `Display` impl, since its `Unknown([u8; 2])` catch-all
  carries a 2-byte payload the macro's single-byte-payload form doesn't
  fit).
- New fuzz target `st377_1`: parses the leading KLV item of arbitrary
  bytes, dispatches by Key to whichever typed parser applies
  (`PartitionPack`/`PrimerPack`/`RandomIndexPack`/`LocalSet`/the four
  Root Metadata Sets), and byte-identical round-trips each.
- Wired into the workspace: root `Cargo.toml` members, `ci.yml`'s
  `no_std` (`thumbv7em-none-eabi`) build loop, and a new
  `release-st377-1.yml` (own `st377-1-v*` tag, independent of the
  lockstep `v*` release — in the spirit of `mpeg-ts`/`st12-1`).
