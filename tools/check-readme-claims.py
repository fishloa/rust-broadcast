#!/usr/bin/env python3
"""Check the cheap README and documentation claims against the repository.

The generator in tools/gen-crate-index.py derives which crates exist and which
are CI-proven `no_std` from the manifests and ci.yml. This checker covers the
remaining prose claims that drifted in #4797:

* a feature named in a README must exist in that crate's [features] (or be an
  optional dependency, which Cargo turns into an implicit feature);
* a `no_std` claim about a crate must be backed by that crate's `#![no_std]`;
* a crate count in a README must equal the count in docs/crates-index.toml;
* three statements that were false on main must stay corrected;
* docs/STANDARDS.md must agree with the generated coverage of `dvb-si` (the
  table tools/gen-dvbsi-coverage.py writes into dvb-si/docs/STANDARDS.md) and of
  `isobmff` (the box count isobmff/tests/it/coverage.rs holds
  isobmff/docs/COVERAGE.md to);
* the overview at the top of docs/PROTOCOLS.md must agree with its details.

Pure Python (tomllib, 3.11+); no cargo and no network. Usage:

    python3 tools/check-readme-claims.py
"""

from __future__ import annotations

import re
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
INDEX = ROOT / "docs" / "crates-index.toml"

BACKTICK = r"`([a-z0-9_-]+)`"
FEATURE_RE = re.compile(r"\bfeatures?\s+(?:" + BACKTICK + r"|\s*\[([^\]]+)\])", re.I)
QUOTED_FEATURE_RE = re.compile(r'"([a-z0-9_-])"')
TABLE_ROW_RE = re.compile(r"^\|\s*`([a-z0-9_-]+)`\s*\|")
CRATE_LINK_RE = re.compile(r"\]\(([A-Za-z0-9_-]+)/\)")
NOSTD_RE = re.compile(r"#!\[no_std\]|`no_std`")
NOSTD_DENY_RE = re.compile(
    r"no `no_std` claim|no longer|former standalone|not `no_std`", re.I
)
COUNT_RE = re.compile(r"\b(\d+)\s+(?:workspace\s+)?crates\b", re.I)
NOSTD_ATTR_RE = re.compile(r"#!\[(?:no_std|cfg_attr\([^\n]*\bno_std\b)")
GENERIC_FEATURE_WORDS = {
    "adds", "and", "are", "builds", "except", "flags", "for", "it", "links", "name",
    "off", "only", "per", "table", "that", "the", "those", "types", "which",
    "with", "without", "disposition", "derives", "every",
}


def read_index(root: Path = ROOT) -> dict:
    with (root / "docs" / "crates-index.toml").open("rb") as handle:
        return tomllib.load(handle)


def indexed_crates(index: dict) -> set[str]:
    return set(index.get("crate", {}))


def readmes(root: Path = ROOT) -> list[tuple[Path, str | None]]:
    found = [(root / "README.md", None)]
    for manifest in sorted(root.glob("*/Cargo.toml")):
        if manifest.parent.name in {"target", "private"}:
            continue
        readme = manifest.parent / "README.md"
        if readme.is_file():
            found.append((readme, manifest.parent.name))
    return [(path, owner) for path, owner in found if path.is_file()]


def crate_features(root: Path, crate: str) -> set[str]:
    manifest = root / crate / "Cargo.toml"
    if not manifest.is_file():
        return set()
    with manifest.open("rb") as handle:
        data = tomllib.load(handle)
    features = set(data.get("features", {}))
    for section in ("dependencies", "dev-dependencies", "build-dependencies"):
        for name, spec in data.get(section, {}).items():
            if isinstance(spec, dict) and spec.get("optional") is True:
                features.add(name)
    for target in data.get("target", {}).values():
        for name, spec in target.get("dependencies", {}).items():
            if isinstance(spec, dict) and spec.get("optional") is True:
                features.add(name)
    return features


def feature_claims(text: str) -> list[tuple[int, str]]:
    """Explicit feature mentions and table rows, outside fenced code blocks."""
    claims: list[tuple[int, str]] = []
    in_features = False
    fenced = False
    for number, line in enumerate(text.splitlines(), 1):
        if line.startswith("```"):
            fenced = not fenced
            continue
        if fenced:
            continue
        if line.startswith("## "):
            in_features = "features" in line.lower()
        if in_features:
            row = TABLE_ROW_RE.match(line)
            if row:
                claims.append((number, row.group(1)))
        for match in FEATURE_RE.finditer(line):
            names = [match.group(1)] if match.group(1) else QUOTED_FEATURE_RE.findall(match.group(2))
            claims.extend(
                (number, name) for name in names if name not in GENERIC_FEATURE_WORDS
            )
    return claims


def claim_owners(line: str, owner: str | None, crates: set[str]) -> list[str]:
    if owner is not None:
        return [owner]
    names = set(CRATE_LINK_RE.findall(line))
    names.update(
        match
        for match in re.findall(r"`([a-z0-9_-]+)`", line)
        if match in crates
    )
    return sorted(names)


def has_nostd_attr(root: Path, crate: str) -> bool:
    source = root / crate / "src" / "lib.rs"
    if not source.is_file():
        return False
    return bool(NOSTD_ATTR_RE.search(source.read_text()[:16000]))


def table_rows(text: str) -> list[list[str]]:
    """The cells of every Markdown table row; an escaped pipe stays in its cell."""
    return [
        [cell.strip() for cell in re.split(r"(?<!\\)\|", line)[1:-1]]
        for line in text.splitlines()
        if line.startswith("|")
    ]


def standard_numbers(cell: str) -> list[str]:
    """`GY/T 420-2025, GY/T 422-2025` -> both numbers, without the year."""
    parts = re.split(r",\s*|\s*\\\|\s*", cell)
    return [re.sub(r"^Rec\. |-(?:19|20)\d\d$", "", part) for part in parts]


def status_word(cell: str) -> str:
    return re.split(r"[ (]", cell, maxsplit=1)[0]


def check_standards_matrix(root: Path) -> list[str]:
    """STANDARDS.md against the generated dvb-si and isobmff coverage.

    A row shared by several crates states the status of all of them together, so
    only a row of `dvb-si` alone must repeat the generated status; every
    standard of the generated table must have a row that names the crate.
    """
    matrix_path = root / "docs" / "STANDARDS.md"
    if not matrix_path.is_file():
        return []
    matrix = [
        (cells[0], set(re.findall(BACKTICK, cells[3])), cells[4])
        for cells in table_rows(matrix_path.read_text())
        if len(cells) == 7
    ]
    problems = []
    generated = (root / "dvb-si" / "docs" / "STANDARDS.md").read_text()
    begin = generated.index("### Standards supported")
    end = generated.index("<!-- END GENERATED", begin)
    for cells in table_rows(generated[begin:end])[2:]:
        for number in standard_numbers(cells[0]):
            exact = re.compile(re.escape(number) + r"(?![\w.])")
            rows = [r for r in matrix if exact.search(r[0]) and "dvb-si" in r[1]]
            if not rows:
                problems.append(f"docs/STANDARDS.md: no row with `dvb-si` for {number}")
            for name, crates, status in rows:
                if crates == {"dvb-si"} and status_word(status) != status_word(cells[4]):
                    problems.append(
                        f"docs/STANDARDS.md: {name} is `{status}`, "
                        f"the generated dvb-si table says `{cells[4]}`"
                    )
    boxes = "ISO/IEC 14496-12:2026"
    coverage = (root / "isobmff" / "docs" / "COVERAGE.md").read_text()
    all_typed = bool(re.search(rf"\ball \d+ {re.escape(boxes)}\s+types\b", coverage))
    rows = [r for r in matrix if r[0] == boxes and "isobmff" in r[1]]
    if not rows:
        problems.append(f"docs/STANDARDS.md: no row with `isobmff` for {boxes}")
    for _, _, status in rows:
        if (status_word(status) == "Full") != all_typed:
            problems.append(
                f"docs/STANDARDS.md: {boxes} is `{status}`, but isobmff/docs/COVERAGE.md "
                f"{'says' if all_typed else 'does not say'} that all registered types are typed"
            )
    return problems


GLANCE_WORDS = {
    "engine": "yes",
    "yes": "yes",
    "part": "part",
    "parts": "part",
    "syntax": "messages only",
    "no": "–",
    "your": "your TLS",
}
# Client side, server side, encryption, multimux in, multimux out.
GLANCE_COLUMNS = (1, 2, 5, 6, 7)


def glance_word(cell: str) -> str | None:
    """The overview's word for a detail cell, which starts with the word that decides it."""
    if cell.startswith("`"):
        return "yes"
    first = re.match(r"\w+", cell)
    return GLANCE_WORDS.get(first.group(0)) if first else None


def check_protocols(root: Path) -> list[str]:
    path = root / "docs" / "PROTOCOLS.md"
    if not path.is_file():
        return []
    overview, _, details = path.read_text().partition("## Details\n")
    shown = {}
    for cells in table_rows(overview):
        link = re.search(r"\]\(#([\w-]+)\)", cells[0])
        if link:
            shown[link.group(1)] = cells[1:]
    expected = {}
    for cells in table_rows(details):
        row = re.search(r'<a id="([\w-]+)">', cells[0])
        if row and len(cells) == 8:
            expected[row.group(1)] = [glance_word(cells[i]) for i in GLANCE_COLUMNS]
    problems = []
    if not expected or list(shown) != list(expected):
        problems.append(
            "docs/PROTOCOLS.md: the overview and the details list different protocols: "
            + ", ".join(sorted(set(shown) ^ set(expected)) or ["another order, or none"])
        )
    for name in shown.keys() & expected.keys():
        if shown[name] != expected[name]:
            problems.append(
                f"docs/PROTOCOLS.md: overview row `{name}` says {shown[name]}, "
                f"its details say {expected[name]}"
            )
    return problems


def check(root: Path = ROOT) -> list[str]:
    index = read_index(root)
    crates = indexed_crates(index)
    known_count = len(crates)
    problems: list[str] = []
    features: dict[str, set[str]] = {}

    for path, owner in readmes(root):
        text = path.read_text()
        for number, name in feature_claims(text):
            line = text.splitlines()[number - 1]
            owners = claim_owners(line, owner, crates)
            if not owners:
                continue
            supported = False
            for candidate in owners:
                if candidate not in features:
                    features[candidate] = crate_features(root, candidate)
                if name in features[candidate]:
                    supported = True
                    break
            if not supported:
                problems.append(
                    f"{path.relative_to(root)}:{number}: no named crate "
                    f"({', '.join(owners)}) has feature `{name}`"
                )
        for number, line in enumerate(text.splitlines(), 1):
            if NOSTD_RE.search(line) and not NOSTD_DENY_RE.search(line):
                owners = claim_owners(line, owner, crates)
                if not owners:
                    continue
                if not any(has_nostd_attr(root, name) for name in owners):
                    problems.append(
                        f"{path.relative_to(root)}:{number}: no_std claim but no "
                        f"crate root has #![no_std] ({', '.join(owners)})"
                    )
            for match in COUNT_RE.finditer(line):
                if int(match.group(1)) != known_count:
                    problems.append(
                        f"{path.relative_to(root)}:{number}: crate count "
                        f"{match.group(1)}, index has {known_count}"
                    )

    stale = [
        ("docs/CRATES.md", "Sans-IO RTMP 1.0", "ingest (publish)", "publish and play"),
        ("CLAUDE.md", "**dash-runtime**", "bounded MPD parser", "broadcast-dash"),
        ("docs/history/migration-notes-downstream.md", "Status:", "Status: DRAFT", "Status: SHIPPED"),
    ]
    for relative, marker, forbidden, required in stale:
        path = root / relative
        for number, line in enumerate(path.read_text().splitlines(), 1):
            if marker not in line:
                continue
            if forbidden in line or required not in line:
                problems.append(
                    f"{relative}:{number}: expected `{required}`, not `{forbidden}`"
                )
    return problems + check_standards_matrix(root) + check_protocols(root)


def main() -> int:
    problems = check()
    for problem in problems:
        print(problem, file=sys.stderr)
    if problems:
        print(f"{len(problems)} README claim(s) disagree with the repository", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
