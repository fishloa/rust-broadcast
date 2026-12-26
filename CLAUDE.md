# CLAUDE.md

Guidance for coding agents working in this repository. Rules and commands only: what each crate does is in
[`docs/CRATES.md`](docs/CRATES.md), the crate READMEs and `docs/`.

## What this is

A Rust workspace of DVB (Digital Video Broadcasting), MPEG, streaming-protocol and media-container crates, published
to crates.io (a few are internal, `publish = false`). Most wire crates are `no_std` + `alloc`; JSON is `serde`,
never a second crate. MSRV is **1.95.0** (workspace `rust-version`, inherited); the committed `Cargo.lock` pins
MSRV-compatible deps, so always build and test with `--locked`.

## Commands

```bash
# Full check, exactly what CI runs (CI sets RUSTFLAGS="-D warnings"):
cargo build --workspace --all-features --locked
cargo test  --workspace --all-features --locked
cargo build --workspace --no-default-features --locked
cargo clippy --workspace --all-features --all-targets --locked -- -D warnings
cargo fmt --all --check
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --all-features --no-deps --locked
cargo build --workspace --examples --all-features --locked && ./tools/run-examples.sh --all-features --locked
python3 tools/gen-crate-index.py --check      # docs/CRATES.md is generated: rerun without --check
python3 tools/check-citations.py
python3 tools/check-doc-links.py
python3 tools/check-readme-claims.py
python3 tools/gen-mp4-boxes-doc.py --check && python3 tools/gen-dvbsi-types-doc.py --check   # isobmff/docs/BOXES.md, dvb-si/docs/TYPES.md (+ pages, src/pages.rs) are generated
python3 tools/readme_snippets.py --check
tools/check-bare-features.sh                   # per-crate feature subsets (CI shards it)

# macOS cannot verify Linux-gated code (`dvb-ci-runtime/src/linux.rs`, behind `cfg(target_os = "linux")`).
# Cross-check that crate before pushing (whole-workspace cross-clippy fails on `ring`'s build script):
rustup target add x86_64-unknown-linux-gnu
cargo clippy -p dvb-ci-runtime --all-features --all-targets --locked \
  --target x86_64-unknown-linux-gnu -- -D warnings

# The clippy canary: a PINNED stable newer than the MSRV, non-blocking in CI. Use it by name (not `+stable`).
# Keep the pin in step with `CANARY_RUST` in .github/workflows/ci.yml; a bump is its own PR.
rustup toolchain install 1.97.1
cargo +1.97.1 clippy --workspace --all-features --all-targets --locked -- -D warnings

# Scoped runs:
cargo test -p dvb-si --all-features                # one crate
cargo test -p dvb-si --test it                    # one integration test file
cargo test -p dvb-si descriptors::pdc              # tests matching a path
cargo test -p workspace-guards --test guards magic_numbers::   # one guard family (filter = family module)

# Analyzer CLI:
cargo run -p dvb-tools -- dump fixtures/ts/m6-single.ts [--json]
cargo run -p dvb-tools -- t2mi <file.ts> [--pid 0xNNN|raw] [--inner] [--plp N]
cargo run -p dvb-tools -- services|epg|pids <file.ts>

# HLS conformance oracle: Apple's mediastreamvalidator (macOS only; skips loudly when absent):
cargo test -p media-doctor --test mediastreamvalidator_oracle --all-features --locked -- --nocapture
```

Formatting is rustfmt-clean and CI-gated. The column-aligned enums (`TableId`, `DescriptorTag`) carry
`#[rustfmt::skip]`; keep it (and the alignment) when editing them, and use the same pattern for a new aligned
table. Cargo.toml manifests keep their manual column alignment. Docs are warning-clean (`RUSTDOCFLAGS="-D
warnings"`); bit-range notation in doc comments must be backticked (`` `[7:4]` ``).

## Workflow: issues, branches, PRs, releases

Work is tracked as GitHub issues and lands via PRs to `main` (use the `gh` CLI).

1. `gh issue list` / `gh issue view <n>` for the spec and acceptance criteria; create an issue first if non-trivial work has none.
2. Branch per issue off `main`, named for the work.
3. Commit style: `feat(carousel): …`, `fix(text): …`, `docs(dvb-si): …`; imperative, specific, cite the spec section when relevant.
4. Open a PR (`gh pr create`, body `Closes #n`). CI must pass: tests on the pinned MSRV 1.95.0 only (all-features in shards, doctests once, `tools/check-bare-features.sh` per-crate `--no-default-features` builds); `cargo fmt --all --check`; clippy `-D warnings` on all targets; docs with `RUSTDOCFLAGS="-D warnings"`; the five Apple targets; fuzz targets build with a 10 s smoke each (60 s and `RUST_BROADCAST_SOAK=1` in nightly); `semver-checks` (non-blocking until the next major release; `tools/semver-check.sh [crate...]` locally). Markdown-only PRs skip everything except `lint`, `docs` and the cheap prep jobs.
5. **Releases are tag-driven and CI-only.** Never `cargo publish` from a workstation. Bump all five lockstep crate versions together (`dvb-si`, `dvb-t2mi`, `dvb-bbframe`, `dvb-conformance`, `dvb-tools`), merge, then push a `v<version>` tag; `release.yml` gates and publishes in dependency order (`dvb-bbframe` first). `broadcast-common` is NOT in the lockstep: it ships from its own `broadcast-common-v*` tag (`release-broadcast-common.yml`); if a wave moves it, publish `broadcast-common-v<x>` first and let it go live. `dvb-stream`, `scte35-splice`, `isobmff` and the other independent crates release on their own cadence or not at all.
6. Every release produces documentation per [`docs/RELEASE-DOCS.md`](docs/RELEASE-DOCS.md) (CHANGELOG → release note → README coverage → crate-root `//!` → Cargo.toml and docs.rs metadata sweep → GitHub Release → verify docs.rs built green).
7. Every new crate clears [`docs/CRATE-ACCEPTANCE.md`](docs/CRATE-ACCEPTANCE.md); every release is audited per [`docs/RELEASE-AUDIT.md`](docs/RELEASE-AUDIT.md) (version and inter-crate dep-ref consistency verified against crates.io, plus the adversarial quality audit). [`docs/AUDIT-LEDGER.md`](docs/AUDIT-LEDGER.md) records which transcription audits are done.

### Epoch-pure compat buckets

Changing which caret-epoch of a workspace sibling a crate builds against is a major-class bump in that crate
(0.x: minor; >=1.0: major): a caret bucket spanning two epochs breaks consumers of both lines. Every published
bucket stays epoch-pure. Checked by `tools/check-published-dep-consistency.py`; the rule is in
[`docs/RELEASE-AUDIT.md`](docs/RELEASE-AUDIT.md) §2.

### Delegated engineering (when authoring is delegated to another agent)

- Owned by the orchestrator, never delegated: story ordering, version semantics (patch = fixes only, minor = additive API, major = breaking; lockstep across the five lockstep crates, `broadcast-common` independent), release bundling (batch related additive stories; ship breaking work alone), and the correctness of CHANGELOG, release notes, README coverage and examples.
- Scope: read the issue and the transcription it cites (`private/specs-verified/`); resolve design ambiguity before delegating.
- Baseline: branch `story/<n>-<slug>` off `main` with in-flight state committed, and commit the gate's inputs first: the transcription in the private repo and a **real fixture** (extracted from a capture or a spec test vector). No spec md plus no real fixture, no delegation.
- Gate: ungameable and includes a real-fixture parse plus byte-exact round-trip; pass it in round one.
- Verification: the orchestrator judges by `git diff` and its own fresh full gate run, never by the delegate's stdout or claims; a test that does not fail when the code is broken is rejected.
- After two failed fix cycles on the same point, take over directly.
- Ship: CHANGELOG, release note, README, examples; branch, PR (`Closes #n`), CI green, merge; then the lockstep bump, `v<version>` tag, and verify all five lockstep crates went live.

## Spec grounding

- All spec material lives **only** in the private git submodule `private/` (repo `rust-broadcast-private`, maintainers only): PDFs at `private/specs/<file>`, transcriptions at `private/specs-verified/<family>/<owner>/<file>.md`. The public tree holds no spec text, notes, clause maps or registries (`enums/**/*.toml`, `allocations.tsv`, …), with no free-licence exception (RFCs and W3C included).
- **Never paste standards text, or own-words spec notes, into a public file.** Code, comments, tests, changelogs and commits cite the private path plus the clause or table.
- Every layout is cited: module doc comments name the spec, section and tag/table_id. Implement or change a layout only after reading its transcription under `private/specs-verified/`.
- Tests and tools that need spec text or registries load them at runtime through `test_fixtures::spec` / `spec_string` (or the `private/` checkout) and skip loudly when `private/` is absent: `SKIP_PRIVATE_FIXTURES=1` or no checkout skips; a missing entry in a present checkout, or `REQUIRE_PRIVATE_FIXTURES=1` without a checkout, is a hard failure. Never `include_str!` a spec file.
- Syntax tables are machine-extracted to `private/specs-verified/dvb/` by `tools/dvb-si-audit/` (pdfplumber; see its README).
- `git submodule update --init private` fetches the submodule; never commit `private` unless the task changes it.

## Fixtures

- Three fixture tiers, one home each: public `fixtures/` → private `private/fixtures/<topic>/` → read-only `third_party/mpeg-ff-conformance` (used in place, never copied). Each topic carries a `PROVENANCE.md`; no file over 50 MB, no Git LFS. Layout rules: [`docs/FIXTURES.md`](docs/FIXTURES.md).
- **There is no local-only fixture tier**: a non-redistributable, unclear-licence or live capture goes in the private repo, never an untracked directory. Tests read only the tiers, through `test_fixtures` (never hand-built fixture paths; a missing fixture in a present checkout must panic, not skip).
- The `scratch` guard bans `std::env::temp_dir()`, `/tmp`, `tempfile::`, `CARGO_TARGET_TMPDIR` and `../target` paths: use `test_fixtures::process::scratch_dir` / `scratch_file` (drop removes the tree).
- CI checks the pinned private commit out with a deploy key (`PRIVATE_FIXTURES_DEPLOY_KEY`, `RUST_BROADCAST_PRIVATE`, `REQUIRE_PRIVATE_FIXTURES=1`), cached once per pinned sha; fork PRs skip. `SKIP_PRIVATE_FIXTURES=1` wins over `REQUIRE_PRIVATE_FIXTURES=1`.

## Code rules

- **No magic numbers** outside `#[cfg(test)]`: every numeric literal other than `0` and `1` is a named constant or enum (never a name that encodes its value, e.g. `BIT3_SHIFT`), enforced by `magic_numbers`.
- **Parse/Serialize contract** (`broadcast_core::traits`, the frozen floor): every wire structure implements the symmetric pair: `Parse<'a>` (`parse(&'a [u8]) -> Result<Self>`, borrows from the input), `ParseWith<'a>` (for a type whose work, nesting or allocation the caller bounds: `parse_with(bytes, &Self::Limits)`; such a type has no `Parse`), and `Serialize` (`serialized_len()`, `serialize_into`, `serialize_append`). Every parser has a symmetric serializer and a **round-trip test**: parse → serialize byte-identical, and serialize → parse equal. `ParsePrefix` returns the bytes a length-delimited structure took; `Stage` (`feed`/`poll`/`finish`/`demand`/`next_deadline`/`on_deadline`) is the streaming contract; `Instant` is monotonic nanoseconds. Text formats have a recorded exception in [`docs/CRATE-ACCEPTANCE.md`](docs/CRATE-ACCEPTANCE.md) (no source passthrough; parse → serialize → re-parse equal, a mutation changes the output). Every field in a section's syntax appears in the parsed struct.
- **Errors**: structured `thiserror` enums with context (`BufferTooShort { need, have, what }`, `InvalidDescriptor { tag, reason }`, …); no `String` errors, no `Box<dyn Error>` in public APIs; every public enum `#[non_exhaustive]`; shared kinds carry no owned data. Parsers validate the tag byte and length before slicing; serializers check `OutputBufferTooSmall` first and write every length and count through the shared checked helper (`descriptors::write_descriptor_header`, `broadcast_core::len::fit_u8`/`fit_u16`/`fit_bits`), never `as u8`/`as u16` or a bitmask (#1129). Reserved-bit policy varies by crate and is stated at the crate root (the workspace default is in the `broadcast-common` crate docs: tolerant parse, preserved on serialize).
- **Labels** (every public spec/field enum, #204): an inherent `pub fn name(&self) -> &'static str` with hand-written `match` arms (the spec token, `"reserved"` for the unknown arm), and `Display` from `broadcast_core::impl_spec_display!(Ty)` / `impl_spec_display!(Ty, Reserved, …)`. Labels live only in `name()`, never in the macro. A new enum gets `name()` + `impl_spec_display!`, or a documented SKIP entry in `label_data.rs`.
- **API conventions**: [`docs/API-CONVENTIONS.md`](docs/API-CONVENTIONS.md) (time types, typed ids, config shape, typed errors, surface rules); read it before a public API change, and update it in the same PR when a change settles a new convention.
- **Library crates choose no limits**: no `Default` for a `*Limits`/`*Timings`/`*Bounds` type, no uncited `DEFAULT_*`/`MAX_*` limits, no `usize::MAX` as a value, no optional "unlimited" field. The caller starts from `for_profile(Profile)` and changes values with `with_*`; exceeding a limit is `LimitExceeded`. Application crates (`multimux`, the CLIs, `dvb-tools`, `ts-fix`, `demo`) keep their own documented numbers. Enforced by `no_library_limits`.
- **Trait-driven dispatch**: a crate's unified enum (`AnyTableSection`, `AnyDescriptor`, `AnyPayload`) is generated by `declare_tables!` / `declare_descriptors!` / `declare_payloads!`: implement the module and its `*Def` trait, add one line to the macro; a drift test pins each id to the trait const.
- **Adding a descriptor or table** (`dvb-si`; follow `descriptors/network_name.rs`): spec-cited module doc → `TAG`/length consts → borrowed struct with `#[cfg_attr(feature = "serde", …)]` (`serde(borrow)` on slices) → `Parse` with tag and length validation → symmetric `Serialize` → in-module unit tests and round-trip coverage. Every file under `src/descriptors/` and `src/tables/` carries real types; there is no stub backlog.
- **dvb-si layout**: `tables/` one file per table (borrowed descriptor loops), `descriptors/` one per tag (`any.rs`: `AnyDescriptor` + `parse_loop`; `registry.rs`: private tags), `carousel/` DSM-CC messages, `text/` Annex A decoding (`DvbText`, `LangCode`), `demux.rs` (`SiDemux`), `mux.rs` (`SiMux`), `services.rs` (`ServiceList`). Features `jiff`, `ts`, `legacy-charsets` on, `serde` off; everything builds `--no-default-features`.
- All CLIs follow [`docs/CLI-STANDARD.md`](docs/CLI-STANDARD.md) (`clap` derive, named flags, `--help`/`--version`).

## Guards (workspace-guards)

Lexical guards live in ONE crate, `workspace-guards`: each family is a module under `workspace-guards/tests/guards/` with a per-crate table `*_data.rs` (crate name plus its reason-carrying SKIP/allow list). A new crate adds a line to each applicable table; it never copies a test file. A `table_covers_every_workspace_member` test fails when a crate is in neither the table nor `EXEMPT`. Run one: `cargo test -p workspace-guards --test guards <family>::` (for example `magic_numbers::`). A tripwire is lexical, not a proof: review is the real control.

| Guard | What it bans | Table |
|---|---|---|
| `magic_numbers` | numeric literals other than 0/1, outside consts, enums, spec-code tables and tests; names encoding values | `magic_numbers_data.rs` |
| `label` | a public `pub enum` without `Display` (minus documented SKIP entries) | `label_data.rs` |
| `non_exhaustive` | a public enum without `#[non_exhaustive]` | `non_exhaustive_data.rs` |
| `truncation` | an unchecked length/count narrowing in a serializer | `truncation_data.rs` |
| `serialize_mask` | a single-field `& MASK` / bare `<<` in a serializer (use `fit_mask`) | `serialize_mask_data.rs` |
| `clock33` | `abs_diff` and any 2^33 literal outside tests; 33-bit wrap goes through `broadcast_common::clock33` | `clock33_data.rs` |
| `panic_idioms` | `.unwrap()`/`.expect(`/`panic!`/`unreachable!`/`todo!`/`unimplemented!` in non-test parse/serialize/convert code | `panic_idioms_data.rs` |
| `no_dom` | an XML tree type, an entity literal or a hand-written escaper where XML is read/written through `quick_xml` | `no_dom_data.rs` |
| `bounded_input` | `fs::read`/`read_to_end`/`read_to_string` (and `tokio::fs` forms), the deleted `transmux::Media`/`Track` IR, `broadcast_common::mux`, the dev-only `test_harness`, in non-test source and examples | `bounded_input_data.rs` |
| `one_box_home` | ISO BMFF four-CC literals and local re-declarations of `isobmff::box_types` header sizes outside `isobmff` | `one_box_home_data.rs` |
| `one_ebml_home` | EBML element-ID literals and VINT encoding outside `broadcast-matroska` | `one_ebml_home_data.rs` |
| `no_library_limits` | a library-chosen limit, timeout, interval, retry count (`Default` on a limits type, uncited `DEFAULT_*`/`*_LIMIT`, literal `Duration`, `unwrap_or(<literal>)`) | `no_library_limits_data.rs` |
| `secret_debug` | a derived `Debug` over a secret-named field, hand-rolled constant-time compare | `secret_debug_data.rs` |
| `foreign_types` | a third-party crate type in a public signature, field, variant payload, trait bound or re-export | `foreign_types_data.rs` |
| `public_fields` | public tuple fields outside the reasoned wire newtypes | `public_fields_data.rs` |
| `dep_policy` | a dependency outside the one-per-purpose list, a banned crate (chrono beside jiff), an unlisted crate depending on `broadcast-net` | `dep_policy_data.rs` |
| de-hand-roll, shapes 1–3 (`handroll_dehandroll.rs`, `handroll_lines.rs`, `handroll_needles.rs`) | hand-rolled HTTP framing, URL parsing, SDP building, date maths, base64 alphabets, `thread::sleep` in async code | `handroll_data.rs` |
| `dvb-si` truncation | unchecked truncation in `descriptors/`/`tables/`/`carousel/` (different detector) | `workspace-guards/tests/guards/truncation.rs` |
| `scratch` | `std::env::temp_dir()`, `/tmp`, `tempfile::`, `CARGO_TARGET_TMPDIR` | `scratch_data.rs` |
| `private_keys` | a tracked private key; mediamtx writing `auto.key`/`auto.crt` | `workspace-guards/tests/guards/private_keys.rs` |
| `async_hygiene`, `blocking_publish`, `spawn_sites`, `live_deliver_flagged`, `deadlines`, `damage_report`, `tls_provider`, `core_api_pin`, `deleted_names`, `fixtures_one_home`, `docs_root`, `lint_suppressions`, `msv_runner`, `oracle_tool_runner`, `public_test_seams`, `test_module_reachability`, `unreferenced_deps`, `one_test_helper_home`, `serialize_mask_accessors` | see each module's doc comment (same directory) | each module's `*_data.rs` where it has one |

`lint_suppressions`: no `#[allow(`/`#![allow(` anywhere in the workspace, fuzz or tools. `core_api_pin`: `broadcast-core`'s public API is frozen by signature (`core_api_pin.txt`), changes need review. `spec_drift` tests stay per crate (compare the crate's enums against the private TOML mirrors, through `test_fixtures::parse_spec_entries`).

## Crates at a glance

One line each; what each crate does, its standards, versions and dependencies are in [`docs/CRATES.md`](docs/CRATES.md) (generated: edit `docs/crates-index.toml`, not the page). Rules that differ from the others only where the row says so.

| Crate | What it is | Notes |
|---|---|---|
| `broadcast-core` | Frozen contract: Parse/Serialize, Stage, errors, wire cursor, timescale, damage report. | Public API pinned by `core_api_pin`: a change needs review. |
| `broadcast-common` | CRC-32, codecs, 33-bit clock, bounded XML, base64, KLV/BER. | Independent versioning (`broadcast-common-v*`); workspace default reserved-bit policy. |
| `broadcast-net` | Retry schedules, timeouts, ABR choice, UDP options, HTTP range/Date/URL helpers. | Only runtimes/clients/`multimux` depend on it. |
| `broadcast-codec` | Sans-IO `Decoder`/`Encoder` seam and provider `Registry`. | Holds no codec; no link-time registration; API 0.x. |
| `broadcast-bitstream` | Codec bitstream parsers: NAL, SPS/PPS, slice headers, HDR, interlace. | Recorded exception to round-trip (facts-only); features gate codecs. |
| `dvb-si` | DVB Service Information and MPEG-2 PSI: tables, descriptors, text, carousel. | The recurring "add a descriptor/table" task; `SiDemux`/`SiMux`; lockstep crate. |
| `mpeg-ts` | MPEG-2 TS packet, adaptation field, PCR, PSI section reassembly. | |
| `container-probe` | Container-format detection over a byte prefix, with scored evidence. | One box/ADTS/MPEG-audio parser shared below it. |
| `dvb-t2mi` | T2-MI packet and payload parsing, pump. | Lockstep crate. |
| `dvb-bbframe` | DVB-S2/S2X/T2 BBFrame headers, user-packet extraction. | Lockstep crate. |
| `scte35-splice` | ANSI/SCTE 35 splice information: commands, descriptors, builders. | Own versioning. |
| `dvb-conformance` | ETSI TR 101 290 transport-stream conformance monitor. | Lockstep crate. |
| `compliance-probe` | Live TR 101 290, PCR-drift and SCTE-35 cue probe over a Trunk. | |
| `dvb-tools` | Analyzer CLI: dump, services, epg, pids, t2mi. | Lockstep crate; CLI standard. |
| `dvb-stream` | Async tokio stream adapters for SI sections and T2-MI. | Own versioning; UDP via `broadcast_net::udp_bind`. |
| `mpeg-pes` | PES depacketization and 33-bit PTS/DTS. | |
| `mpeg-ps` | MPEG-2 Program Stream framing and sans-IO `PsScanner`. | |
| `dvb-subtitle` | ETSI EN 300 743 bitmap subtitle segments. | |
| `dvb-vbi` | VBI data carriage in DVB PES and teletext page decode. | |
| `scte104` | ANSI/SCTE 104 automation-to-compression DPI messages. | |
| `ssai-runtime` | Sans-IO SCTE-35 SSAI core with HLS Interstitials rendering. | |
| `playout-runtime` | Sans-IO linear channel playout and SCTE-35 splice points. | |
| `cc-data` | Closed-caption cc_data() carriage (CEA-608/708 triplets). | |
| `caption-convert` | Caption/subtitle conversion to and from WebVTT and SRT. | |
| `broadcast-subtitle` | Timed subtitle events for a player: DVB bitmap and teletext Show/Clear. | |
| `dvb-ci` | DVB Common Interface (EN 50221) APDUs, PDUs, CA_PMT builder. | |
| `dvb-ci-runtime` | EN 50221 driver runtime, resource state machines, `ci-probe`. | Linux-gated code: cross-clippy before pushing. |
| `dvb-csa` | DVB Common Scrambling Algorithm (CSA2) cipher. | Oracle-validated against `libdvbcsa`. |
| `dvb-simulcrypt` | DVB SimulCrypt head-end CA message framing. | |
| `st291` | SMPTE ST 291-1 ANC data packets over TS/PES and RTP. | Feature `rtp` for ST 2110-40. |
| `st12-1` | SMPTE ST 12-1 Linear Timecode (LTC) codeword. | |
| `st337` | SMPTE ST 337 burst-preamble framing over AES3. | |
| `st377-1` | SMPTE ST 377-1 MXF: KLV, partition packs, structural metadata. | |
| `rdd29` | SMPTE RDD 29 Dolby Atmos bitstream framing and metadata. | |
| `ule` | Unidirectional Lightweight Encapsulation (RFC 4326) over TS. | |
| `rmt-flute` | ALC/LCT/FLUTE/NORM multicast object-delivery wire formats. | |
| `atsc3-route` | ATSC 3.0 ROUTE constants, FEC payload IDs, codepoint table. | Archived, maintenance only. |
| `rtp-packet` | RTP/RTCP packet headers, payload formats, reorder buffer. | One owner of RFC 3550/RTCP; `fmtp` renderers here. |
| `rist-runtime` | RIST Simple/Main Profile RTCP and retransmission engine. | |
| `st2022` | SMPTE ST 2022-6 HBRMT header and ST 2022-7 seamless merger. | |
| `timed-metadata` | SCTE-35 ↔ HLS EXT-X-DATERANGE ↔ DASH emsg; 33-bit PTS unrolling. | |
| `ttml-subtitle` | W3C TTML2 / IMSC 1.1 parser and profile validator. | `std`-only document/validation; `quick-xml` the one XML dep. |
| `dvb-mabr` | DVB multicast ABR session-configuration XML parser/serializer. | `std`-only. |
| `broadcast-hls` | HLS playlist syntax: media/master playlists, LL-HLS, EXT-X-KEY. | Kept apart from the container hub. |
| `broadcast-matroska` | EBML and Matroska/WebM element syntax, reader, writer. | One EBML element-ID home (`one_ebml_home`). |
| `broadcast-dash` | MPEG-DASH MPD model, bounded parser, SegmentTemplate grammar. | MPD written only here (no hand-built MPD XML). |
| `broadcast-cpix` | DASH-IF CPIX 2.3 content-key documents, decryptor. | Never verifies signatures; no network. |
| `broadcast-smooth` | Smooth Streaming (MS-SSTR) manifest syntax. | |
| `isobmff` | ISO/IEC 14496-12:2026 box syntax, sans-IO reader, writers, items. | One box-type home (`one_box_home`); counts in `coverage::TYPED_BOXES`. |
| `isobmff-tokio` | Async (tokio) driver over the isobmff reader. | Reuses driver sizing, no drift. |
| `isobmff-private-format` | Worked example of an outside-crate box plug-in. | `publish = false`, path-only dev cycle. |
| `transmux` | Any-to-any container remux hub: demux, segment, protect, package. | Spokes are features; `cli` gives the packager binary. |
| `broadcast-loudness` | EBU R 128 / BS.1770-5 loudness measurement. | Compliance vectors are the hard gate; no wire format. |
| `buffering-runtime` | Sans-IO live-TS playout buffer controller (PDV, policy). | Integer-only, C-ABI-friendly plain data. |
| `broadcast-auth` | HTTP/RTSP auth: client credentials and server `Verifier`. | |
| `rtsp-runtime` | Sans-IO RTSP 1.0/2.0 client and server engines. | `Transport`/`Session` headers by `lex.rs` (documented exception). |
| `hls-runtime` | Sans-IO LL-HLS client and origin engines. | `Trunk` is the single copy, never a second cache. |
| `dash-runtime` | Sans-IO DASH player and DASH-IF ingest engines. | No I/O, no clock reads. |
| `smooth-runtime` | Sans-IO Smooth Streaming client engine (and origin). | No I/O, no clock reads. |
| `broadcast-client` | One sans-IO `Session` over HLS, DASH, Smooth, RTSP, RTMP, SRT, UDP/RTP. | All limits are caller-built limits; no `Default`. |
| `srt-runtime` | SRT packet codecs, HSv5 handshake, ARQ, TSBPD, congestion control. | Binds via `broadcast_net::udp_bind`. |
| `rtmp-runtime` | Sans-IO RTMP 1.0 publish and play engine, AMF0, FLV tags. | |
| `webrtc-runtime` | Sans-IO WHIP/WHEP HTTP signalling engine. | `std`; no I/O adapter. |
| `media-plane` | Live-origin spine: dialers, ingest sessions, Trunk ring hub. | The writer's cost grows with each cursor: one per distinct consumer, never one per viewer. |
| `dvr-runtime` | Sans-IO DVR archive: one playlist per period over one media file. | One owner of its on-disk format. |
| `multimux` | Multi-input, multi-output repackaging HTTP origin (tokio + axum). | Application crate: its own documented defaults live in `defaults`. |
| `media-doctor` | Container/stream diagnostics, optional Prometheus endpoint and CLI. | |
| `ts-fix` | MPEG-2 TS repair/remux engine and CLI. | |
| `ts-remux` | N-input to one CBR MPTS remultiplexer (sans-IO `Stage` + CLI). | Every number is a caller-built `RemuxLimits`. |
| `test-fixtures` | Fixture loader, scratch dirs, bounded process/oracle helpers. | Never published; the one fixture path owner. |
| `test-harness` | Shared test bridges (collect, DASH rig, configs). | Never published; tests only. |
| `test-alloc` | Counting/capping `GlobalAlloc` wrappers for allocation tests. | Never published; all `unsafe` confined. |
| `workspace-guards` | Workspace-wide lexical guards and their per-crate tables. | Never published; see the Guards section above. |

`tombstones/` holds the deprecated crates `mp4-emsg`, `rtcp-packet` and `tshttp-runtime`: do not add to them.

Python bindings for `dvb-si`/`dvb-t2mi` live in `bindings/python/` (PyO3/maturin, not a workspace member, depends on published versions).
