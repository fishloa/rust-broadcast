# CLAUDE.md

Guidance for coding agents working in this repository. Rules and commands only: what each crate does is in
[`docs/CRATES.md`](docs/CRATES.md), the crate READMEs and `docs/`.

## What this is

A Rust workspace of DVB, MPEG, streaming-protocol and media-container crates, published to crates.io (a few are
internal, `publish = false`). Most wire crates are `no_std` + `alloc`; JSON is `serde`, never a second crate. MSRV is
**1.95.0** (`rust-toolchain.toml` and workspace `rust-version`); the committed `Cargo.lock` pins MSRV-compatible deps,
so always build and test with `--locked`.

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

# macOS cannot verify `dvb-ci-runtime/src/linux.rs` (`cfg(target_os = "linux")`); cross-check before pushing
# (whole-workspace cross-clippy fails on `ring`'s build script):
rustup target add x86_64-unknown-linux-gnu
cargo clippy -p dvb-ci-runtime --all-features --all-targets --locked \
  --target x86_64-unknown-linux-gnu -- -D warnings

# Clippy canary: a pinned stable newer than the MSRV, non-blocking in CI; use it by name (not `+stable`).
# Keep the pin equal to `CANARY_RUST` in .github/workflows/ci.yml; a bump is its own PR.
rustup toolchain install 1.97.1
cargo +1.97.1 clippy --workspace --all-features --all-targets --locked -- -D warnings

# Scoped runs:
cargo test -p dvb-si --all-features                # one crate
cargo test -p dvb-si --test it                    # one integration test file
cargo test -p dvb-si descriptors::pdc              # tests matching a path
cargo test -p workspace-guards --test guards magic_numbers::   # one guard family (filter = family module)

# Analyzer CLI (see dvb-tools --help):
cargo run -p dvb-tools -- dump fixtures/ts/m6-single.ts [--json]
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
4. Open a PR (`gh pr create`, body `Closes #n`). CI must pass: the commands above on the pinned MSRV 1.95.0 only, the five Apple targets, fuzz targets with a 10 s smoke each (60 s and `RUST_BROADCAST_SOAK=1` nightly), and `semver-checks` (non-blocking until the next major release; `tools/semver-check.sh [crate...]` locally). Markdown-only PRs skip everything except `lint`, `docs` and the cheap prep jobs.
5. **Releases are tag-driven and CI-only.** Never `cargo publish` from a workstation. Bump the five lockstep crates (`dvb-si`, `dvb-t2mi`, `dvb-bbframe`, `dvb-conformance`, `dvb-tools`) together, merge, then push a `v<version>` tag; `release.yml` gates and publishes in dependency order (`dvb-bbframe` first). `broadcast-common` is NOT in the lockstep: it ships from its own `broadcast-common-v*` tag (`release-broadcast-common.yml`); if a wave moves it, publish it first and let it go live. Every other crate releases on its own tag and cadence, or not at all.
6. Every release produces documentation per [`docs/RELEASE-DOCS.md`](docs/RELEASE-DOCS.md) and is audited per [`docs/RELEASE-AUDIT.md`](docs/RELEASE-AUDIT.md); every new crate clears [`docs/CRATE-ACCEPTANCE.md`](docs/CRATE-ACCEPTANCE.md). [`docs/AUDIT-LEDGER.md`](docs/AUDIT-LEDGER.md) records which transcription audits are done.

### Epoch-pure compat buckets

Changing which caret-epoch of a workspace sibling a crate builds against is a major-class bump in that crate
(0.x: minor; >=1.0: major): a caret bucket spanning two epochs breaks consumers of both lines. Every published
bucket stays epoch-pure. Checked by `tools/check-published-dep-consistency.py`; the rule is in
[`docs/RELEASE-AUDIT.md`](docs/RELEASE-AUDIT.md) §2.

### Delegated engineering (when authoring is delegated to another agent)

- The orchestrator owns, never delegates: story ordering, version semantics (patch = fixes only, minor = additive API, major = breaking; lockstep across the five lockstep crates, `broadcast-common` independent), release bundling (batch additive stories; ship breaking work alone), and the correctness of CHANGELOG, release notes, README coverage and examples.
- Baseline: branch `story/<n>-<slug>` off `main` with in-flight state committed; first commit the gate's inputs: the transcription in the private repo and a **real fixture** (from a capture or a spec test vector). No transcription plus no real fixture, no delegation. Resolve design ambiguity before delegating.
- Gate: ungameable, with a real-fixture parse plus byte-exact round-trip, passing in round one. The orchestrator judges by `git diff` and its own fresh full gate run, never the delegate's claims; a test that does not fail when the code is broken is rejected. After two failed fix cycles on one point, take over.
- Ship: CHANGELOG, release note, README, examples; PR (`Closes #n`), CI green, merge; then the lockstep bump, `v<version>` tag, and verify all five lockstep crates went live.

## Spec grounding

- All spec material lives **only** in the private git submodule `private/` (repo `rust-broadcast-private`, maintainers only): PDFs at `private/specs/<file>`, transcriptions at `private/specs-verified/<family>/<owner>/<file>.md`. The public tree holds no spec text, notes, clause maps or registries (`enums/**/*.toml`, `allocations.tsv`, …), with no free-licence exception (RFCs and W3C included).
- **Never paste standards text, or own-words spec notes, into a public file.** Code, comments, tests, changelogs and commits cite the private path plus the clause or table.
- Every layout is cited: module docs name the spec, section and tag/table_id. Read its transcription under `private/specs-verified/` before implementing or changing one.
- Tests and tools that need spec text or registries load them at runtime through `test_fixtures::spec` / `spec_string` (or the `private/` checkout) and skip loudly when `private/` is absent: `SKIP_PRIVATE_FIXTURES=1` or no checkout skips; a missing entry in a present checkout, or `REQUIRE_PRIVATE_FIXTURES=1` without a checkout, is a hard failure. Never `include_str!` a spec file.
- `git submodule update --init private` fetches the submodule; never commit `private` unless the task changes it.

## Fixtures

- Three fixture tiers, one home each: public `fixtures/` → private `private/fixtures/<topic>/` → read-only `third_party/mpeg-ff-conformance` (used in place, never copied). Each topic carries a `PROVENANCE.md`; no file over 50 MB, no Git LFS. Layout rules: [`docs/FIXTURES.md`](docs/FIXTURES.md).
- **There is no local-only fixture tier**: a non-redistributable, unclear-licence or live capture goes in the private repo, never an untracked directory. Tests read only the tiers, through `test_fixtures` (never hand-built fixture paths; a missing fixture in a present checkout must panic, not skip).
- The `scratch` guard bans `std::env::temp_dir()`, `/tmp`, `tempfile::`, `CARGO_TARGET_TMPDIR` and `../target` paths: use `test_fixtures::process::scratch_dir` / `scratch_file` (drop removes the tree).
- CI checks the pinned private commit out with a deploy key and sets `REQUIRE_PRIVATE_FIXTURES=1`; fork PRs skip. `SKIP_PRIVATE_FIXTURES=1` wins over it.

## Code rules

- **Numbers**: name a number when the name says something the number does not: a code or limit from a standard, a value used in more than one place, a size that is not obvious. Write it directly where a name would only repeat it: halving, bytes and bits (`8`, `>> 8`, `0xFF`), time units (`60`, `1000`), a field width beside the field's name (`read_bits(3, "video_format")`). Never a name that encodes the value. The `magic_numbers` guard catches the rest: hexadecimal codes and large numbers.
- **One function per job.** Before writing one, look for the one that exists; two that do nearly the same thing drift apart, and one of them keeps the bug. To bring two together, first ask of each difference whether it must exist, and remove those without a reason: then the logic merges by itself. Never merge them with a mode (a `bool` or enum parameter, a `match kind` inside). Where a standard demands a difference, the common step becomes a small function with a meaning of its own. If the result is not shorter and easier to read, leave the two and say why.
- **Parse/Serialize contract** (`broadcast_core::traits`, frozen): every wire structure implements `Parse<'a>` (borrows from the input) or, when the caller bounds its work, nesting or allocation, `ParseWith<'a>` (`parse_with(bytes, &Self::Limits)`; no `Parse`), plus `Serialize` (`serialized_len`, `serialize_into`, `serialize_append`), with a **round-trip test**: parse → serialize byte-identical, serialize → parse equal. A reader that only takes facts out of a structure (as `broadcast-bitstream`'s) needs neither; its module doc says it reads facts only. `ParsePrefix` returns the bytes a length-delimited structure took; `Stage` is the streaming contract; `Instant` is monotonic nanoseconds. Text formats have a recorded exception in [`docs/CRATE-ACCEPTANCE.md`](docs/CRATE-ACCEPTANCE.md). Every field in a section's syntax appears in the parsed struct.
- **Errors**: structured `thiserror` enums with context (`BufferTooShort { need, have, what }`, `InvalidDescriptor { tag, reason }`, …); no `String` errors, no `Box<dyn Error>` in public APIs; every public enum `#[non_exhaustive]`. Parsers validate the tag byte and length before slicing; serializers check `OutputBufferTooSmall` first and write every length and count through the checked helpers (`descriptors::write_descriptor_header`, `broadcast_core::len::fit_u8`/`fit_u16`/`fit_bits`), never `as u8`/`as u16` or a bitmask (#1129). No `.unwrap()`, `panic!` or `todo!` in library code; `.expect("why it cannot fail")` only where the type or the line before guarantees it (`chunks_exact`, `first_chunk`, a `NonZero` of a literal), never on anything hostile input reaches (`panic_idioms`). The reserved-bit policy is stated at each crate root (workspace default in the `broadcast-common` docs: tolerant parse, preserved on serialize).
- **Labels** (#204): every public spec enum has `name()` with the token from the standard, and `Display`. A table of codes is written once, one row per code, with `broadcast_core::spec_enum!`; write the functions by hand only where a plain table does not fit.
- **API conventions**: [`docs/API-CONVENTIONS.md`](docs/API-CONVENTIONS.md) (time types, typed ids, config shape, typed errors, surface rules); read it before a public API change, and update it in the same PR when a change settles a new convention.
- **Library crates choose no limits**: no `Default` for a `*Limits`/`*Timings`/`*Bounds` type, no uncited `DEFAULT_*`/`MAX_*`, no `usize::MAX` as a value, no optional "unlimited" field. The caller starts from `for_profile(Profile)` and uses `with_*`; exceeding a limit is `LimitExceeded`. Application crates (`multimux`, the CLIs, `dvb-tools`, `ts-fix`, `demo`) keep their own documented numbers (`no_library_limits`).
- **Trait-driven dispatch**: a crate's unified enum (`AnyTableSection`, `AnyDescriptor`, `AnyPayload`) is generated by `declare_tables!` / `declare_descriptors!` / `declare_payloads!`: implement the module and its `*Def` trait, add one line to the macro; a drift test pins each id to the trait const.
- **Adding a descriptor or table** (`dvb-si`; follow `descriptors/network_name.rs`): spec-cited module doc → `TAG`/length consts → borrowed struct with `#[cfg_attr(feature = "serde", …)]` (`serde(borrow)` on slices) → `Parse` with tag and length validation → symmetric `Serialize` → in-module unit tests and round-trip coverage. Every file under `src/descriptors/` and `src/tables/` carries real types; there is no stub backlog.
- **dvb-si layout**: `tables/` one file per table, `descriptors/` one per tag (`any.rs`: `AnyDescriptor` + `parse_loop`; `registry.rs`: private tags), `carousel/`, `text/` (Annex A), `demux.rs`, `mux.rs`, `services.rs`. Features `jiff`, `ts`, `legacy-charsets` on, `serde` off; everything builds `--no-default-features`.
- All CLIs follow [`docs/CLI-STANDARD.md`](docs/CLI-STANDARD.md) (`clap` derive, named flags, `--help`/`--version`).

## Guards (workspace-guards)

Lexical guards live in one crate, `workspace-guards`: each family is a module under `workspace-guards/tests/guards/` whose doc comment says what it bans and why, with a per-crate table `*_data.rs` (the crate and its reasoned SKIP/allow list). Run one with `cargo test -p workspace-guards --test guards <family>::`; a failing guard prints the lines and what it wants. A new crate adds a line to each applicable table and never copies a test file (`table_covers_every_workspace_member` fails otherwise). A guard is a tripwire, not a proof; if one forces code that is harder to read, question the guard (raise it in the issue or PR) rather than obey it blindly.

Families: `magic_numbers`, `label`, `non_exhaustive`, `truncation`, `serialize_mask`, `serialize_mask_accessors`, `clock33`, `panic_idioms`, `no_dom`, `bounded_input`, `one_box_home`, `one_ebml_home`, `no_library_limits`, `secret_debug`, `foreign_types`, `public_fields`, `dep_policy`, `handroll_dehandroll`, `handroll_lines`, `handroll_needles`, `scratch`, `private_keys`, `lint_suppressions` (only `#[expect(lint, reason = "…")]` on one item), `core_api_pin`, `engine_verbs`, `async_hygiene`, `blocking_publish`, `spawn_sites`, `live_deliver_flagged`, `deadlines`, `damage_report`, `tls_provider`, `deleted_names`, `fixtures_one_home`, `docs_root`, `msv_runner`, `oracle_tool_runner`, `public_test_seams`, `test_module_reachability`, `unreferenced_deps`, `one_test_helper_home`. `spec_drift` tests stay per crate (the crate's enums against the private TOML mirrors, through `test_fixtures::parse_spec_entries`).

## Crate rules

What each crate is, its standards and versions: [`docs/CRATES.md`](docs/CRATES.md) (generated: edit `docs/crates-index.toml`). Only the rules to know before touching a crate:

- `broadcast-core`: public API pinned by `core_api_pin`; a change needs review.
- `broadcast-common`: independent versioning (`broadcast-common-v*`); carries the workspace default reserved-bit policy.
- `broadcast-net`: only runtimes, clients and `multimux` depend on it.
- `broadcast-codec`: holds no codec; no link-time registration; API 0.x.
- `broadcast-bitstream`: most readers only take facts out and have no serializer; features gate codecs.
- `dvb-ci-runtime`: Linux-gated code; cross-clippy before pushing.
- `dvb-stream`, `srt-runtime`: bind UDP via `broadcast_net::udp_bind`.
- `rtp-packet`: the one owner of RFC 3550/RTCP; `fmtp` renderers live here.
- `rtsp-runtime`: `Transport`/`Session` headers go through `lex.rs` (the documented exception).
- `hls-runtime`: `Trunk` is the single copy, never a second cache. `dash-runtime`, `smooth-runtime`: no I/O, no clock reads.
- `broadcast-client`, `ts-remux`: every limit is caller-built; no `Default`.
- `media-plane`: the writer's cost grows with each cursor: one per distinct consumer, never one per viewer.
- `dvr-runtime`: the one owner of its on-disk format. `buffering-runtime`: integer-only, C-ABI-friendly plain data.
- `multimux`: application crate, its own documented defaults live in `defaults`; no protocol code.
- `broadcast-dash`: the only place an MPD is written. `broadcast-matroska`: the one EBML element-ID home. `isobmff`: the one box-type home, counts in `coverage::TYPED_BOXES`; `isobmff-tokio` reuses its driver sizing.
- `broadcast-cpix`: never verifies signatures; no network. `ttml-subtitle`, `dvb-mabr`: `std`-only; `quick-xml` is the one XML dependency.
- `broadcast-loudness`: compliance vectors are the hard gate.
- `atsc3-route`: archived, maintenance only. `isobmff-private-format`, `test-fixtures`, `test-harness`, `test-alloc`, `workspace-guards`: never published.
- `tombstones/` holds the deprecated crates `mp4-emsg`, `rtcp-packet`, `tshttp-runtime`: do not add to them.

Python bindings for `dvb-si`/`dvb-t2mi` live in `bindings/python/` (PyO3/maturin, not a workspace member, depends on published versions).
