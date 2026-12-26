#!/usr/bin/env python3
"""Classify a change set for ci.yml's `changes` job.

Reads changed paths (one per line) on stdin and prints `rust=true` or
`rust=false`, then `api=true` or `api=false`. `rust=false` only when EVERY path is Markdown under `docs/` or a
non-README `.md` file: no Rust job can be affected by those. A crate README is
`include_str!`-ed into its crate docs (a doctest), so any README.md counts as
Rust-relevant, as do docs/GETTING-STARTED.md and docs/guides/, whose programs are
doctests of test-harness. An empty change set is Rust-relevant (fail safe).

`api=true` when any path can change a crate's public API: a file under some
`<crate>/src/` or any `Cargo.toml` (features and dependencies shape the API
too). It gates the semver-checks job. An empty change set is API-relevant.
"""

import posixpath
import sys

DOCTESTED = ("docs/GETTING-STARTED.md", "docs/guides/")


def is_docs_only(path: str) -> bool:
    path = path.strip()
    if not path.endswith(".md"):
        return False
    if posixpath.basename(path) == "README.md":
        return False
    return not path.startswith(DOCTESTED)


def rust_relevant(paths: list[str]) -> bool:
    paths = [p for p in (p.strip() for p in paths) if p]
    if not paths:
        return True
    return not all(is_docs_only(p) for p in paths)


def touches_api(path: str) -> bool:
    parts = path.strip().split("/")
    return posixpath.basename(path.strip()) == "Cargo.toml" or "src" in parts[1:-1]


def api_relevant(paths: list[str]) -> bool:
    paths = [p for p in (p.strip() for p in paths) if p]
    if not paths:
        return True
    return any(touches_api(p) for p in paths)


def main() -> int:
    paths = sys.stdin.read().splitlines()
    print(f"rust={'true' if rust_relevant(paths) else 'false'}")
    print(f"api={'true' if api_relevant(paths) else 'false'}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
