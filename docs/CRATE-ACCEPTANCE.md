# Crate acceptance standard (every crates.io publish)

The consolidated hard bar **every crates.io publish** clears -- not just new crates. A **new crate** clears the entire bar; a **new version** of an existing crate keeps the whole crate compliant and holds any newly-added wire type to the same invariants. Gated per-release via [`RELEASE-AUDIT.md`](RELEASE-AUDIT.md).
Companion to [`DESCRIPTOR-ACCEPTANCE.md`](DESCRIPTOR-ACCEPTANCE.md) (descriptor-level),
[`RELEASE-DOCS.md`](RELEASE-DOCS.md) (per-release docs) and [`RELEASE-AUDIT.md`](RELEASE-AUDIT.md)
(pre-tag battery). Where those overlap, this doc is the index; they hold the detail.

> **This is a living document.** As we learn how to build these crates well, tighten it —
> every recurring failure mode becomes a line here so it is gated, not rediscovered. Improve
> code, docs, and quality all round, continuously. (CLAUDE.md "continuous improvement".)

## 1. Wire contract — the non-negotiable invariants

### Binary wire formats
- **Symmetric `Parse` + `Serialize`** for every wire structure, with a **round-trip test that is byte-identical** — `parse(real_bytes) → serialize → ==` the input bytes, INCLUDING stuffing/padding/reserved bits. "Semantic" round-trip (re-parse → fields equal) is **NOT sufficient** — it is passed by garbage and by raw-passthrough serializers.
- **No `self.raw` passthrough** in serialize: lengths/offsets are COMPUTED from fields, never stored-and-echoed. `grep self.raw` inside serialize must be empty.

### Text/markup formats (XML, M3U8, MPD, and similar)
Byte-identical round-trip for text formats **requires** storing and re-emitting source spans (comments, attribute order, namespace prefix spelling, whitespace, empty-element form) — which IS the `self.raw` passthrough the binary rule bans. The anti-cheat property is therefore enforced directly instead of via a proxy the format cannot honestly satisfy:
- **No source passthrough**: the serializer builds output **solely from the typed model**. `grep` for stored-source echo must be empty.
- **`parse → serialize → re-parse` must yield an equal document** (fields compare equal; structural fidelity).
- **Mutating any field must change the output** — this is what kills a passthrough serializer, since an echo cannot reflect a mutation.
- **The crate's README must enumerate every way its output may differ from its input** (comments, attribute ordering, prefix spelling, whitespace, empty-element form). Byte-identity is not required, and a crate must not fake it by storing raw spans.

### Reserved-bit / trailing-byte policy (workspace-wide; issue #1139)
One rule for every wire crate; the authoritative statement is the `broadcast-common` crate-level docs ("Reserved-bit and trailing-byte policy").
- **Parse is tolerant.** A non-conformant reserved bit or a trailing byte that real senders emit is accepted, never an error (stricter validation is a documented per-crate choice, e.g. `dvb-t2mi` rejects non-zero RFU).
- **Serialize preserves what was parsed.** Reserved bits are captured on parse in typed, spec-named fields (right-aligned to their width, documented with the spec + edition table) and re-emitted verbatim; never a raw passthrough blob (`self.raw` stays banned). A real sender that deviates from the governing edition therefore re-serializes **byte-identically** (`dvb-si` descriptors, `mpeg-ps`, `rmt-flute`, `cc-data` fixed bits, `rtp-packet`'s `rtcp` `profile_extensions`, `isobmff`'s `emsg` flags). Such a crate's real-fixture round-trip must be byte-exact including those bits, and an allowlist of tolerated real-sender deviations is only for genuinely unparseable sender bugs, never for reserved-bit differences.
- **Constructed values default to the edition value**: `new(..)` / `Default` give `1` for `reserved_future_use` / H.222.0 "reserved", `0` for `reserved_zero_future_use`, with explicit per-field exceptions (e.g. AC-3 `reserved_flags` = `0000`) documented on the field. Each preserved-reserved type needs a test that parsed non-default bits round-trip and a test that the default-constructed value serializes the edition value. (Crates not yet migrated — `mpeg-pes`, `transmux` — still normalize on serialize.)
- A caller that needs byte-for-byte preservation of reserved bits in a not-yet-migrated crate **keeps the original bytes**.
- **Trailing bytes inside a descriptor/section body are never silently dropped without a documented decision**: keep them in a typed field, or document the field/struct as "ignored".
- **Reserved bytes are always written explicitly** by `serialize_into`, never skipped on the assumption of a pre-zeroed buffer.

### Shared (both format classes)
- **No raw-byte public API** for structured data: fully typed (typed `Vec`/enums). Only genuinely-opaque blobs (compressed/private/unknown) stay `&[u8]`, documented as such.
- **Numbers** outside `#[cfg(test)]`: a hex code or a large number is a named const or enum; small decimals, units and byte masks are written directly (`magic_numbers`).
- **`#[non_exhaustive]`** on every public enum/struct that may gain variants/fields.
- **Decode-completeness**: every coded spec field that maps to a name has a typed accessor — clients never re-implement a spec lookup table.

### Recorded exception — `broadcast-bitstream` (facts-only in v1)

`broadcast-bitstream` is a **recorded exception** to the symmetric-serializer and
byte-exact-round-trip invariant. It reads codec facts (NAL classification, stream
format conversion, access-unit boundaries) and has no writer for most of them yet,
so a round trip cannot honestly exist. The exception is the one recorded in
[`docs/superpowers/specs/2026-11-26-bitstream-and-codec-seam-design.md`](superpowers/specs/2026-11-26-bitstream-and-codec-seam-design.md)
§5.3, and it is removed type by type on that design's §8 roadmap (lossless parse
plus a writer for H.264 SPS/PPS, HEVC VPS/SPS/PPS, AC-3/E-AC-3, DTS core, AV1
sequence headers and MPEG-2 sequence headers, each an additive release).

**Not waived:** real-fixture parse tests, the fuzz targets, spec-drift tests, the
private-field rule, `#[non_exhaustive]` and the label convention. The stream-format
converters that return bytes (`annexb_to_length_prefixed`,
`length_prefixed_to_annexb`, `normalise_nal_length_size`, `build_adts_header`,
`AudioSpecificConfig::to_adts_header`, `Hdr10PlusMetadata::to_hevc_prefix_sei_nal`
and `hdr::to_hevc_declarative_sei_nal`) are a second recorded exception to the
no-raw-byte rule, stated in each function's documentation: they convert bytes to
bytes, and their round trip is asserted byte-identically.

### Recorded exception - `broadcast-net` (no wire format)

`broadcast-net` is a foundation crate for the runtimes, not a wire crate, so the
symmetric-serializer and byte-exact-round-trip invariant, the real-fixture parse
gate and the spec-drift tests do not apply: it holds retry and timeout policy,
UDP socket options as data and HTTP range, `Date` and URL helpers, none of which
is a coded wire structure. **Not waived:** the six-gate suite, `#[non_exhaustive]`,
the label convention, the no-magic-number and de-hand-roll guards, the full
RELEASE-DOCS set, and one rule in the other direction: no wire or syntax crate may
depend on it (`workspace-guards`, `dep_policy::only_listed_crates_depend_on_broadcast_net`).
It reads no clock and carries no `Default` that chooses a timeout, schedule or bound.

### Recorded exception - `ts-remux` (no wire format of its own)

`ts-remux` schedules and rewrites packets of formats that `mpeg-ts` and `dvb-si`
already parse and serialize symmetrically, so it has no wire structure of its own
and the symmetric-serializer and spec-drift rules do not apply to it. **Not
waived:** the real-fixture gate (real SPTS and MPTS captures), an independent
oracle (TSDuck `tsanalyze --normalized`, plus `dvb-conformance` for TR 101 290),
the six-gate suite, a fuzz target, the caller-supplied-limits rule and the
`Damage` reports for every drop, limit hit and repair.

### Caller-supplied limits and best effort (every crate)

- **Every limit is the caller's.** A hostile-input cap or a buffering hold is a
  required argument or a plain `*Limits`/`*Timings`/`*Bounds` literal with no
  `Default`, no `Option` meaning "unlimited" and no `usize::MAX` in production;
  the application crates hold the numbers. A limit hit is a typed error and is
  checked before anything is allocated.
- **Best effort, reported.** A reader skips what it cannot use and publishes a
  `broadcast_core::damage::Damage` for it, refusing only what makes playback
  impossible; a silent skip is a defect.
- **Doc snippets run.** Every Rust snippet in a README is a doctest of its crate
  (include the README in `lib.rs` under `cfg(doctest)` where the crate-root
  documentation is not the README); examples and snippets spell their own limits.

### API conventions

The public API follows [`API-CONVENTIONS.md`](API-CONVENTIONS.md); a deviation needs a written reason in the PR.

## 2. Spec grounding & sourcing discipline
- **Module docs cite the spec** (name, section, tag/box/table id). Where it's a parser, transcribe the cited syntax into `private/specs-verified/<family>/<crate>/` in the private companion repo (**verbatim spec text lives ONLY there**; the public `<crate>/docs/` keeps data (`*.toml` registries), free-licence text (IETF/W3C), own-words notes and a `README.md` pointer to the private path). **How to cite:** code and docs cite the private path directly (`private/specs/<file>` for PDFs and texts, `private/specs-verified/<family>/<owner>/<file>.md` for transcriptions) plus clause/table; there is no map. Never paste standards text into a public file to make a citation resolve.
- **Final published editions only.** Cite the final edition; a draft is allowed only for the five named exceptions in [`API-CONVENTIONS.md`](API-CONVENTIONS.md) (Sources: RFC 8216bis, WHEP, SRT, WebVTT, Opus in ISOBMFF) and is re-grounded when the final text is obtained. A de facto layout needs two agreeing sources and a real file, and never names an implementation's source code as its source.
- **No implementation without a verified primary source.** Never encode a value/layout from memory or "well-known facts". If no source: mark GAP, don't fabricate.
- **Verify the SOURCE, not name-presence.** A spec/fixture that merely *mentions* a structure is not a syntax source (profiles reference; they don't reproduce). Check the actual field tables. (Session lesson: CFF/UltraViolet, ETSI ECI — all profile/reference docs, rejected.)
- **pdf2md gate**: transcribe spec tables with `pdf2md … --report`; require **exit 0** (value-verified). A **scanned/image PDF has no text layer → unverifiable** → cross-check source only, never a verified primary. Orchestrator produces the verified md once; delegates format from the md, never re-read the PDF.
- **Spec-posture departure** (impl-cited instead of spec-cited, e.g. paid ISO codec specs) is allowed **only for explicitly-designated crates** (e.g. `transmux`) and **only with golden-byte / reference-player validation** standing in for the citation.

## 3. Real-fixture gate (the bug-catcher)
- A **committed real fixture** (broadcast capture / spec test vector), not hand-made happy-path bytes. Real data carries the reserved bits, mixed stream_ids, stuffing, and layouts that expose bugs.
- Parser crate: **parse + round-trip the real fixture** (byte-exact for binary; equal re-parse for text/markup).
- Transform/repair/mux crate: **fault-inject → operate → assert-known-good** on real data (oracle = the clean original or a third-party reference). Each operation gets its own biting test.
- **Tests must BITE**: stub the impl to a no-op and the test must FAIL. A green suite that a wrong impl also passes is not a gate.
- **Fixtures must be genuine**: unscrambled, structurally valid for the field under test. (Session lesson: scrambled packets misparse as plausible typed fields under loose assertions — byte-identical + provenance checks catch it.)
- **Fixture home is never "local-only".** A fixture is either (a) committed public under the crate's `fixtures/` or the workspace `fixtures/` with a `fixtures/PROVENANCE.md` row (permissive licence quoted), or (b) in the PRIVATE repo `private/fixtures/<topic>/` with a `PROVENANCE.md` (non-redistributable, unclear licence, live-captured; Git LFS over 50 MB). Never an untracked/gitignored directory, never "on my machine", never copyleft. Tests resolve fixtures only via the `test-fixtures` crate (public → private → fetched `private fixtures/`); it skips loudly when `private/` is not checked out and panics when it is but the entry is missing. A brief/PR/comment/doc that says "local-only" or "archive-gated" is a defect — say "in the private fixtures repo".
- Fixtures read at runtime via `concat!(env!("CARGO_MANIFEST_DIR"), …)` + `std::fs` — NEVER a bare relative path (silently skips under cargo's CWD), NEVER `include_bytes!` for example fixtures (breaks publish/docs.rs), NEVER a skip-on-missing branch (a missing fixture must panic, or the gate vacuously passes).

### Test-integrity hard gates (issue #1131 -- "tests that cannot fail")
Each of these is a gate, not advice; a crate or new wire type that misses one is not accepted.
- **Byte-exact against the ORIGINAL fixture slice.** The round-trip gate compares the serializer output to the bytes sliced from the committed real fixture. Never compare parsed ASTs to each other, and never compare against re-canonicalised bytes (both pass when parse and serialize are wrong in the same way; #1045, #1047). A parse failure that degrades to a raw `Unknown` passthrough must fail the gate, not satisfy it.
- **An independent oracle per protocol/format.** Expected values must come from something that is not this crate's own encoder/serializer: libsrt (SRT), ffmpeg / GPAC `MP4Box` (ISO BMFF, CMAF, TS), Apple `mediastreamvalidator` (HLS), libebur128 / the EBU Tech 3341 + 3342 files (loudness), libzvbi (teletext/VBI), TSDuck (TS/SI), spec worked examples. A test whose only expected values are produced by the crate's own serializer (self-vs-self, a mock that returns 0, a synthetic fixture made by the crate's encoder) does **not** count toward the gate. State the oracle in the crate README/test module doc; if none exists, record the gap.
- **Tests drive production code in place (issue #4897).** A copy or transcription of our own production code, whether named "oracle", "legacy" or "reference", is never a test oracle: it checks itself and drifts silently when production changes. Use instead an independent reference written from the spec definition, an outside tool, spec vectors, hand-derived values, or invariants on real fixtures.
- **One real or oracle-produced fixture per spec branch**: each box/section version (v0 and v1), each flag combination, each length-form (e.g. BER short/long), count 0 and count >= 2. A branch with no real fixture is untested.
- **>= 2 entities wherever a uniqueness or cross-entity invariant exists** (two PLPs, two services, two tracks, two PIDs, two sessions). Single-entity fixtures hide cross-entity bugs.
- **Sibling-grep on every fix.** A fix PR greps the whole workspace for sibling copies of the same bug class, fixes them or files issues, and adds a regression test per sibling; the PR states the grep used. Record the class in the "Bug classes seen" table in [`RELEASE-AUDIT.md`](RELEASE-AUDIT.md) section 3.6.

## 4. The 6-gate CI suite (run by the orchestrator, not on a delegate's say-so)
`cargo build --workspace --all-features --locked` · `cargo test --workspace --all-features --locked` ·
`cargo build --workspace --no-default-features --locked` · `cargo clippy --workspace --all-features --all-targets --locked -- -D warnings` ·
`cargo fmt --all --check` · `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --all-features --no-deps --locked`.
Plus **MSRV 1.95.0** (`rust-toolchain.toml`, single source) and, for `no_std` crates, a **bare-metal `thumbv7em-none-eabi`** build.

## 5. `no_std`, labels, fuzz, examples, CLI
- **`no_std` + `alloc`** where practical; `--no-default-features` + bare-metal build green.
- **#204 label convention**: every public spec/field enum has `name()` with the token from the standard, and `Display`; a table of codes is declared once with `broadcast_common::spec_enum!`, by hand only where a plain table does not fit; a line in the `label` table of `workspace-guards` (`workspace-guards/tests/guards/label_data.rs`; a documented SKIP list in that line for non-label enums). Do not copy a per-crate `label_coverage.rs`.
- **Magic numbers**: a line in the `magic_numbers` table of `workspace-guards` (`workspace-guards/tests/guards/magic_numbers_data.rs`) with its allowlist — a hex code or a number above the direct set (decimals up to 64, `100`, `1000`, `1024`, `1_000_000`, `1_000_000_000`, the masks `0x0F`/`0xF0`/`0xFF`/`0xFFFF`) in production code is a named constant (the field or role, never the value) or a std form (`u8::BITS`, `size_of::<T>()`); each allow entry pins the exact trimmed source line with its reason, and a stale entry fails.
- **No-hand-roll tripwire** (protocol/runtime crate): a line in the de-hand-roll tables of `workspace-guards` (`workspace-guards/tests/guards/handroll_data.rs`, pick the scanner shape that fits; do not copy a per-crate `no_handroll_guard.rs`) — a lexical tripwire scanning `src/**/*.rs` outside `#[cfg(test)] mod` bodies for the de-hand-roll spec **§5** pattern list (`"HTTP/1.`, `"\r\n\r\n"`, `find("://")`, `strip_prefix("<scheme>://")`, SDP `"a=`/`"m=`/`"v=0` building, `civil_from_days`/`days_from_civil`, a base64 alphabet literal, `thread::sleep`/`sleep(` in non-test async code), with a **reasoned allowlist**. Each allow entry names the file, pins the exact source line (so a new occurrence of the same needle elsewhere still fails) and gives the reason; a genuinely-infeasible site is a **documented exception** in the de-hand-roll spec §9, not a silent allow. The module doc states it is a lexical tripwire and that review is the real control.
- **Bounded input** (any crate that opens a file): a line in the `bounded_input` table of `workspace-guards` (`workspace-guards/tests/guards/bounded_input_data.rs`) — non-test `src/` and `examples/` may not call `fs::read`/`fs::read_to_string`/`read_to_end`/`read_to_string` (or the `tokio::fs` forms), name the whole-input `transmux::Media`/`transmux::Track` IR or the deleted `broadcast_common::mux` paths, or use the dev-only `test_harness` in production source. Stream media through the matching stage/scanner and read a small document through `broadcast_common::bounded` with a named `Limit`.
- **Fuzz target** added (the workspace fuzzes every parser crate; nightly fuzz-build gate).
- **≥2 runnable examples** (`cargo run -p <crate> --example …`), fixtures via `std::fs` at runtime.
- **CLI** (if any) follows [`CLI-STANDARD.md`](CLI-STANDARD.md): clap derive, named flags, no positional magic numbers, auto `--help`/`--version`.

## 6. Docs & release ([`RELEASE-DOCS.md`](RELEASE-DOCS.md))
README dependency snippets (`crate = "x.y"` / `crate = { version = "x.y", … }`) for workspace crates are **tool-checked, never hand-versioned**: `python3 tools/prepare-release.py --check-readmes [crate=ver …]` fails on any disagreement with the crate's current/planned version, and the release apply path rewrites them (`tools/readme_snippets.py`).
CHANGELOG (Keep-a-Changelog) · `docs/release-notes/<ver>.md` · README (badges, install, quickstart, spec cite, license) · crate-root `//!` with spec citation + embedded example list · `[package.metadata.docs.rs]` (all-features + `doc(cfg)`) · GitHub Release. **Docs are updated in the same PR as the change**, not batched.

## 7. Versioning & releases
Independent crates version on their own cadence; lockstep crates move together. Dep-ref consistency verified against crates.io ground truth (the partial-publish trap). **Tag-driven, CI-only publish — never `cargo publish` from a workstation.** No publish without explicit owner sign-off.

---
### Acceptance checklist (tick before any publish -- new crate or new version)
- [ ] Symmetric parse/serialize + round-trip test (**byte-identical** for binary; **equal re-parse + mutation-bites** for text/markup)
- [ ] No `self.raw` passthrough · no raw-byte public API · no unnamed hex code or large number outside a constant (`magic_numbers` guard) · `#[non_exhaustive]`
- [ ] Spec-cited modules; sources verified (no fabrication; pdf2md exit 0 / cross-checked)
- [ ] Round-trip is **byte-exact against the original fixture slice**; an **independent oracle** is named; a fixture per spec branch and >= 2 entities for uniqueness invariants (section 3 test-integrity gates)
- [ ] Reserved-bit / trailing-byte policy followed (section 1): tolerant parse, reserved bits preserved on serialize (typed fields), edition-value defaults for constructed values, explicit reserved writes
- [ ] Every limit caller-supplied (no `Default` on a limits type); reader skips reported as `Damage`; README snippets run as doctests
- [ ] Committed **real fixture**; per-op **biting** test (fault-inject→assert-known-good for transforms)
- [ ] 6-gate CI suite + MSRV 1.95.0 (+ thumbv7em if no_std) — run by the orchestrator
- [ ] #204 labels + a `workspace-guards` table line for every guard that applies (`non_exhaustive`, `label`, `truncation`, `clock33`, `magic_numbers`, `one_box_home` when it touches ISO BMFF boxes, de-hand-roll, `secret_debug`) · fuzz target · ≥2 examples · CLI-STANDARD (if CLI)
- [ ] No-hand-roll tripwire (`tests/*guard*.rs`) with a reasoned, line-pinned allowlist (protocol/runtime crate)
- [ ] RELEASE-DOCS complete (CHANGELOG/release-note/README/crate-root/docs.rs metadata)
- [ ] Versioning + dep-refs consistent; publish staged for owner sign-off
