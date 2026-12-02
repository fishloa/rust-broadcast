#!/usr/bin/env python3
"""Helpers for tools/semver-check.sh: which crates to check, and what a run said.

    tools/semver_plan.py plan [--changed-from-stdin]
        prints `<crate> <manifest-version>` for every publishable workspace
        crate; with --changed-from-stdin (changed paths, one per line) only the
        crates whose `src/` or `Cargo.toml` changed plus every workspace crate
        that depends on one of them (a re-exported item moves with its source).
    tools/semver_plan.py summary
        reads one `cargo semver-checks` run on stdin and prints the bump it
        asked for: `major`, `minor`, `none` or `unknown`.
"""

import json
import posixpath
import re
import subprocess
import sys

SUMMARY = re.compile(r"Summary (?:semver requires new (major|minor) version|no semver update required)")


def publishable(metadata: dict) -> list[dict]:
    members = set(metadata["workspace_members"])
    return sorted(
        (p for p in metadata["packages"] if p["id"] in members and p.get("publish") is None),
        key=lambda p: p["name"],
    )


def _crate_dir(metadata: dict, package: dict) -> str:
    root = metadata["workspace_root"].rstrip("/") + "/"
    return posixpath.dirname(package["manifest_path"]).removeprefix(root)


def touches_api(crate_dir: str, path: str) -> bool:
    if not path.startswith(crate_dir + "/"):
        return False
    inside = path[len(crate_dir) + 1 :]
    return inside.startswith("src/") or inside == "Cargo.toml"


def affected(metadata: dict, changed: list[str]) -> list[dict]:
    packages = publishable(metadata)
    names = {p["name"] for p in packages}
    hit = {
        p["name"]
        for p in packages
        if any(touches_api(_crate_dir(metadata, p), c.strip()) for c in changed)
    }
    grew = True
    while grew:
        grew = False
        for p in packages:
            if p["name"] in hit:
                continue
            deps = {d["name"] for d in p["dependencies"] if d.get("kind") != "dev"}
            if deps & hit & names:
                hit.add(p["name"])
                grew = True
    return [p for p in packages if p["name"] in hit]


def required_bump(text: str) -> str:
    m = SUMMARY.search(text)
    if not m:
        return "unknown"
    return m.group(1) or "none"


def load_metadata() -> dict:
    out = subprocess.run(
        ["cargo", "metadata", "--no-deps", "--format-version", "1", "--locked"],
        check=True,
        capture_output=True,
        text=True,
    )
    return json.loads(out.stdout)


def main(argv: list[str]) -> int:
    if len(argv) >= 2 and argv[1] == "plan":
        metadata = load_metadata()
        if "--changed-from-stdin" in argv[2:]:
            packages = affected(metadata, sys.stdin.read().splitlines())
        else:
            packages = publishable(metadata)
        for p in packages:
            print(p["name"], p["version"])
        return 0
    if len(argv) == 2 and argv[1] == "summary":
        print(required_bump(sys.stdin.read()))
        return 0
    print(__doc__, file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv))
