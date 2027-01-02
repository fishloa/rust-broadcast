# Crate documentation standard

What every crate's `README.md` and crate-root `//!` documentation must contain,
in what order, and how each claim in it is kept true. It applies to every
published crate in the workspace and to every new crate (it is part of the
[CRATE-ACCEPTANCE](CRATE-ACCEPTANCE.md) bar). [RELEASE-DOCS](RELEASE-DOCS.md)
says *when* documentation is refreshed (every release); this document says
*what* it is.

The reader is someone deciding whether this crate does what they need. The
first screen must answer: what is it, which standard and edition, how much of
it, and how do I call it.

## Rules

1. **Two surfaces, one story.** crates.io renders the crate's `README.md`;
   docs.rs renders the crate-root `//!` documentation in `lib.rs`. They are
   written separately and must agree:
   - **README** (crates.io, GitHub): what the crate is, the standards table,
     the coverage at a glance, a short example, and a link to the docs.rs
     guide. Long coverage or evidence tables live in `<crate>/docs/COVERAGE.md`,
     linked from the README. Its code blocks still compile as doctests through
     `#[cfg(doctest)] struct ReadmeDoctests;` in `lib.rs`.
   - **Crate-root guide** (docs.rs), in this order: what the crate is for and
     where it sits; `# Quickstart`, a doctest that runs; `# How do I...`, one
     line per common task naming the entry types and the example that shows
     it (each example named must use the API named; a task without one says
     "no example yet"); `# Modules`, every public module once, grouped by
     area; `# Feature flags`; `# Spec citations`.
   - Every published crate has `#![deny(missing_docs)]`, and every public
     item says what it is for in the caller's terms, not a restatement of its
     name.
2. **Every claim is checked against the code or the spec transcription.** A
   standards row, a feature description or a "supports X" sentence is written
   by reading the module that implements it and the spec transcription it
   cites, not from memory, the issue text or another README. If it cannot be
   confirmed, write **unverified**. Never round "most of" up to "complete".
3. **Editions come from the vendored spec.** Cite the edition the code was
   written against, exactly as the module doc or the spec transcription
   header names it (`ETSI EN 300 468 V1.20.1`, `ANSI/SCTE 35 2023r1`,
   `SMPTE ST 377-1:2019`). Do not cite a newer edition the code has not been
   checked against.
4. **No hand-typed counts where a generator can produce them.** "115
   descriptors", "all 12 packet types", "29 table ids" go stale silently. Either
   generate the table or list (rule 5) or phrase the claim so it stays true
   ("every descriptor tag in EN 300 468 V1.20.1 Table 12") and back it with a
   test that enumerates the set.
5. **Generated tables have a drift guard.** A coverage table produced by a
   script must sit between `<!-- BEGIN GENERATED: <name> (<script>) -->` and
   `<!-- END GENERATED: <name> -->` markers, and the script must have a
   `--check` mode that runs in CI or in a test. The workspace crate index
   (`tools/gen-crate-index.py --check`) is the model.
6. **Say what it does not do.** Gaps are part of the contract: unimplemented
   clauses, payloads kept opaque, features that need `std`, profiles not
   covered. A part that is missing and named is fine; one that reads as there is
   a bug.
7. **Quick start compiles.** The quick-start block is a doctest (no `ignore`,
   no `no_run` unless it does I/O, and then still compiled). Dependency lines
   such as `my-crate = "0.5"` are checked against the manifest version by
   `tools/readme_snippets.py --check`.
8. **Plain words.** Name the standard, the structure and the type. No
   marketing adjectives, no "blazing fast", no emoji.
9. **Workspace-wide facts live once.** MSRV, licence and the
   `Parse`/`Serialize` contract are stated briefly per crate and linked to the
   workspace docs rather than re-explained at length.
10. **Claims match the code.** `tools/check-readme-claims.py` (CI lane `docs`)
    fails when a README names a feature absent from the crate's `[features]`,
    claims `no_std` without a crate-root attribute, or states a crate count
    that disagrees with `docs/crates-index.toml`.

## Where a page lives and how it links

A reader arrives on GitHub, crates.io or docs.rs. From each of them every page
of a crate must be reachable, and no link may be dead.

**Place: a fact lives with its owner, once.** Everything else links to it.

- One crate (what it does, types, supports, how it is configured): that crate's
  README (short), `<crate>/docs/*.md` (one subject each) and crate-root docs.
- Several crates (protocols, what to use, architecture, guides): `docs/`.
- Developing this repository: contributor pages, never linked as if they were for
  users. Under `<crate>/docs/` such a page carries
  `<!-- audience: contributors -->`.
- A second copy is allowed only if a generator writes it and checks it.

**Links.** What works depends on where the text is shown:

| Text | Shown on | Links to files | Links to Rust items |
|---|---|---|---|
| Page under `docs/`, root README | GitHub | relative | docs.rs URL |
| Crate README | GitHub, crates.io | full GitHub URL | docs.rs URL |
| `//!` and `///` | docs.rs | full GitHub URL | intra-doc links |
| Page under `<crate>/docs/` | GitHub, and docs.rs when included | full GitHub URL | docs.rs URL |

- A full GitHub URL names the `main` branch, a docs.rs URL names `latest`:

  ```markdown
  [all crates](https://github.com/fishloa/rust-broadcast/blob/main/docs/CRATES.md)
  [`Parse`](https://docs.rs/broadcast-core/latest/broadcast_core/traits/trait.Parse.html)
  ```
- docs.rs shows only rustdoc. A page that users of the API need is therefore also
  a documentation-only module, listed on the crate root:

  ```rust,ignore
  #[cfg(doc)]
  #[doc = include_str!("../docs/<page>.md")]
  pub mod <page> {}
  ```

  The file must be in the package: no `exclude` that covers it, and no path that
  leaves the crate. `cargo package --list` shows it.
- An anchor is a link too. GitHub and rustdoc build anchors differently for
  letters outside ASCII; if they differ, link the page.
- Each page under `<crate>/docs/` starts with one line that leads back to the
  README and docs.rs and across to its sibling pages.
- A link to another page of the same crate that rustdoc shows is written as a
  reference link (`[text][outputs]`), defined at the end of the file with the
  page's GitHub URL; a section gets a name of its own (`[outputs#low-latency]:
  .../OUTPUTS.md#low-latency`). The name is the page's module name (or
  `crate-readme` for the README and crate root), and `<crate>/docs/rustdoc-links.md`
  defines every such name for docs.rs (`crate::pages::outputs`). Every page
  module includes that file before the page, so the link stays on docs.rs and
  goes to GitHub from the repository.
- `docs.rs/.../latest` shows the last release. A link to an item that is new on
  `main` is dead there until the next release; that is accepted.

`python3 tools/check-doc-links.py` checks all of this except the navigation line;
`--crate <crate>` limits it to one crate, and `--rustdoc target/doc` after
`cargo doc` adds the docs.rs items. CI runs both forms. Crates that do not comply
yet are listed in `DEBT` in that file; take yours out when it is clean.

## Standards tables

A standards table answers what a user asks: what of this standard can I use here,
can I read it, write it, or both, and what is still missing. It measures the part
we offer, not our distance from the whole standard. Four columns, with these
headings ([STANDARDS.md](STANDARDS.md) has `Crate(s)` as well):

| Standard and edition | What you can use | Read / write | Still missing |
|---|---|---|---|
| ETSI EN 300 743 V1.6.1 | All subtitling segments and the pixel data | both | nothing |
| ITU-T H.264 (08/2024) | Sequence parameter set: profile, level, picture size, frame rate | read | buffer sizes, scaling lists |

- **Standard and edition**: the edition the code was written against. If neither
  the code nor its transcription records one, write "edition not recorded".
- **What you can use**: the part in words ("sequence and picture parameter sets"),
  a clause number after it if it helps. One row per part: if one half is complete
  and the other is not, write two rows. If all we give is bytes, names or limits,
  say so here: "type and payload, as bytes", "the names of the codes".
- **Read / write**: `read`, `write` or `both`; for what is not a data format, the
  verb or role (`check`, `measure`, `decrypt`, `client`, `server`, `client and server`).
- **Still missing**: `nothing`, or what is not there yet, the most useful to a
  user first. Never empty. `nothing` is a promise about the part named in the row:
  someone went through the text element by element and found each one in the code,
  read, kept in a typed field and, for `both`, written back; for a protocol, a
  check or an algorithm, each rule. Finding the names of the fields in the code is
  not enough. If nobody has done that, or the text is not held, the cell says
  exactly `none known (not compared with the text)`.
- **By design** is not missing. Say it once above or under the table ("By design:
  no decoding of pictures or sound"), or as `nothing; by design: ...` in a row it
  alone concerns.
- What has no code at all has no row. One sentence under the table names it:
  "Not there at all: ...".
- Plain words: "not reported", not "walked and not reported". The words "partial",
  "full" and "as listed" do not stand alone in a cell: they do not say which part.

`tools/check-readme-claims.py` checks the headings, that no cell is empty, that
none of those words stands alone, and that "none known" stands in its exact form.

## Checklist

Copy this into the PR description when you write or rewrite a crate README.

- [ ] Title is the crate name; first paragraph is one sentence saying what it
      is and which standard it implements.
- [ ] Badges: crates.io version, docs.rs, licence, MSRV.
- [ ] **What it does / what it does not do** section, the "does not" list
      non-empty unless the crate genuinely covers its whole standard.
- [ ] **Standards supported** table in the form of [Standards tables](#standards-tables),
      a row per usable part. Every `nothing` under "Still missing" compared element
      by element with the text (private: `private/specs-verified/`, `private/specs/`);
      otherwise `none known (not compared with the text)`.
- [ ] **Feature flags** table: every feature in `Cargo.toml`, its default, what
      it enables, and whether it needs `std`. Must match `[features]` exactly.
- [ ] **Quick start**: a compiling doctest of the most common use, plus the
      `[dependencies]` line with the current version.
- [ ] **Coverage** detail for large surfaces (descriptor lists, box lists,
      message types): generated where possible (rule 5).
- [ ] **Design notes**: zero-copy borrowing, the parse/serialize round-trip
      invariant, the reserved-bit policy, `no_std` + `alloc` status (and
      whether CI proves it: the crate is in the `no-std` job list in
      `.github/workflows/ci.yml`), the `name()`/`Display` label convention.
- [ ] **Related crates**: which workspace crates feed this one and which
      consume it (see [CRATES.md](CRATES.md)).
- [ ] **MSRV and licence** lines.
- [ ] Crate root carries the guide of rule 1 (Quickstart doctest, How do I...
      with every example checked against the API it names, every module
      indexed, feature flags), `#![deny(missing_docs)]`, and the README
      doctested through `#[cfg(doctest)]`.
- [ ] `Cargo.toml` `description` matches the README's first sentence in
      substance (it feeds the crates.io search line and
      [CRATES.md](CRATES.md)).
- [ ] The crate's row in [`crates-index.toml`](crates-index.toml) and in
      [STANDARDS.md](STANDARDS.md) agrees with the README; run
      `python3 tools/gen-crate-index.py`.
- [ ] `cargo test -p <crate> --doc --all-features --locked` and
      `RUSTDOCFLAGS="-D warnings" cargo doc -p <crate> --all-features --no-deps --locked`
      pass.

## README skeleton

Copy, then replace every `<...>`. Delete a section only if the note under it
says it may be deleted.

````markdown
# <crate-name>

[![crates.io](https://img.shields.io/crates/v/<crate-name>.svg)](https://crates.io/crates/<crate-name>)
[![docs.rs](https://img.shields.io/docsrs/<crate-name>)](https://docs.rs/<crate-name>)
[![License](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#licence)
[![MSRV](https://img.shields.io/badge/MSRV-1.95.0-blue.svg)](#msrv)

<One sentence: what the crate is and which standard (with edition) it implements.>

## What it does

- <capability, naming the structure or clause>
- <capability>

## What it does not do

- <clause / structure / profile not implemented, and where to look instead if
  another crate covers it>
- <payload kept opaque, and why>

## Standards supported

| Standard and edition | What you can use | Read / write | Still missing |
|---|---|---|---|
| <ETSI EN 300 468 V1.20.1, DVB Service Information> | <tables (§5), descriptors (§6), text (Annex A)> | <read / write / both> | <nothing, or what is not there yet> |

By design: <what this crate leaves out on purpose, once>. Not there at all: <parts without code>.

<If the crate has pages under `docs/`: one line per page with its full GitHub URL.>

## Feature flags

| Feature | Default | Enables | Needs `std` |
|---|---|---|---|
| `std` | yes | <`std::error::Error` impls, ...> | yes |
| `serde` | <yes/no> | <`Serialize` on the public types> | no |

## Quick start

```toml
[dependencies]
<crate-name> = "<major.minor>"
```

```rust
use broadcast_core::{Parse, Serialize};
// <the most common use, end to end, asserting on a real value>
```

## Coverage

<For a large surface: a generated table between BEGIN/END GENERATED markers,
with its --check wired into CI. Delete this section for small crates whose
"What it does" list is already complete.>

## Design notes

- **Zero-copy:** parsed types borrow from the input (`&'a [u8]`).
- **Round trip:** every type implements `Parse` and `Serialize`;
  parse then serialize is byte-identical, and tests enforce it on real fixtures.
- **Reserved bits:** <policy: preserved / must-be-one checked / rejected>.
- **`no_std`:** <`#![no_std]` + `alloc` with default features off, proven in
  CI on `thumbv7em-none-eabi` / `std` only, because ...>.
- **Labels:** spec enums expose `name()` and `Display` with the spec's own
  names; reserved values render as `reserved(0xNN)`.

## Related crates

- [`<crate>`](https://crates.io/crates/<crate>) — <how it relates>

See the [workspace crate map](https://github.com/fishloa/rust-broadcast/blob/main/docs/CRATES.md).

## MSRV

Rust 1.95.0, shared by the whole workspace.

## Licence

Licensed under either of MIT or Apache-2.0, at your option.
````

## Crate-root front page (when the README cannot be included)

```rust
//! <Same first sentence as the README.>
//!
//! | Standard and edition | What you can use | Read / write |
//! |---|---|---|
//! | <...> | <...> | <...> |
//!
//! # Quick start
//!
//! ```
//! // <compiling example>
//! ```
//!
//! # Feature flags
//!
//! <same table as the README>
#![cfg_attr(docsrs, feature(doc_cfg))]
```

Feature-gated public items carry
`#[cfg_attr(docsrs, doc(cfg(feature = "...")))]`, and the crate's
`Cargo.toml` has `[package.metadata.docs.rs] all-features = true` so docs.rs
shows them (see [RELEASE-DOCS](RELEASE-DOCS.md)).
