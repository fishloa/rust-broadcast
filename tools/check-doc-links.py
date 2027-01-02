#!/usr/bin/env python3
"""Guard for dangling documentation references.

Scans:
  * docs/**/*.md
  * crate README.md files (*/README.md, README.md)
  * rustdoc line comments (//, ///, //!) in *.rs

Checks (exit 1 on any finding):
  1. relative Markdown links / backticked relative repo paths that do not resolve;
  2. citations of docs/... paths that do not exist on disk;
and the rules of docs/DOC-STANDARD.md, "Where a page lives and how it links":
  3. a URL of this repository on GitHub (blob, tree or raw, branch main) names a
     file that exists and, for a Markdown file, a heading that exists;
  4. an anchor of a relative or same-page link names a heading that exists;
  5. no relative file link in a published crate's README (also shown on crates.io),
     in `//!` or `///` text, and in a Markdown file that rustdoc includes
     (docs.rs); such an included file has no intra-doc link either (GitHub shows
     it as brackets), lies inside its crate and is not excluded from the package;
  6. a docs.rs URL of a workspace crate starts with the crate's module name and,
     with --rustdoc, names a page and an anchor of the built documentation;
  7. every Markdown page under <crate>/docs/ is reached from the crate's README
     and, unless it carries `<!-- audience: contributors -->`, from its rustdoc;
  8. a GitHub URL to a page the same crate shows in its rustdoc (its included
     pages and its README) is only allowed as a reference definition whose name
     is also defined in that crate's `docs/rustdoc-links.md`.

Checks 3 to 7 skip records of the past (CHANGELOG.md, docs/history/,
docs/release-notes/, docs/superpowers/). A crate named in DEBT still has findings
from before those checks: they are printed and do not fail. The list only
shrinks: a crate in it without findings fails until it is taken out.

Usage:
    python3 tools/check-doc-links.py                       # no cargo, no network
    python3 tools/check-doc-links.py --rustdoc target/doc  # after cargo doc
    python3 tools/check-doc-links.py --crate dvb-si        # one crate, DEBT or not
"""

import argparse
import fnmatch
import os
import posixpath
import re
import subprocess
import sys
import tomllib
from urllib.parse import unquote
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
MD_LINK = re.compile(r"\[[^\]]*\]\(([^)\s]+)(?:\s+\"[^\"]*\")?\)|^\[[^\]]+\]:\s*(\S+)", re.M)
BACKTICK = re.compile(r"`([^`\n]+)`")
CITE = re.compile(r"(?<![\w./-])((?:[\w.+-]+/)*docs/[\w.+/-]*[\w-]\.(?:md|html|tsv))")

def tracked() -> list[str]:
    try:
        out = subprocess.run(
            ["git", "-c", "core.quotepath=false", "ls-files"], cwd=ROOT,
            capture_output=True, text=True, check=True,
        ).stdout
        return out.splitlines()
    except Exception:
        result = []
        for p in ROOT.rglob("*"):
            if ".git" in p.parts:
                continue
            if p.is_file():
                result.append(str(p.relative_to(ROOT)))
        return result






def scan_files() -> list[Path]:
    return [
        ROOT / f for f in tracked()
        if f.endswith("README.md") or (f.startswith("docs/") and f.endswith(".md"))
    ]


def crate_root(path: Path) -> Path:
    cur = path.parent
    while cur != ROOT and cur != cur.parent:
        if (cur / "Cargo.toml").is_file():
            return cur
        cur = cur.parent
    return ROOT


def resolve_candidates(f: Path, token: str) -> bool:
    token = token.strip()
    cands = [f.parent / token]
    if (ROOT / token).exists():
        cands.append(ROOT / token)
    cr = crate_root(f)
    cands.append(cr / token)
    for c in cands:
        try:
            if c.exists():
                return True
        except OSError:
            pass
    return False


def is_relative_path(tok: str) -> bool:
    return ("./" in tok) or ("../" in tok)


def check_markdown(f: Path, errors: list[str]) -> None:
    text = f.read_text(encoding="utf-8", errors="replace")
    rel = str(f.relative_to(ROOT))
    text_no_code = re.sub(r"`[^`]*`", "", text)
    # (a) relative markdown links
    for m in MD_LINK.finditer(text_no_code):
        tgt = m.group(1) or m.group(2)
        if not tgt:
            continue
        if re.match(r"^[a-z][a-z0-9+.-]*:|^#|^/", tgt):
            continue
        path = tgt.split("#")[0].split("?")[0]
        if not path:
            continue
        resolved = (f.parent / path)
        try:
            resolved = resolved.resolve()
        except OSError:
            pass
        if not resolved.exists():
            errors.append(f"{rel}: relative Markdown link does not resolve: {tgt}")
    # (a) backticked relative repo paths
    for m in BACKTICK.finditer(text):
        tok = m.group(1).strip()
        if not tok or " " in tok:
            continue
        if tok.startswith("http") or tok.startswith("#"):
            continue
        if "*" in tok or "<" in tok or ">" in tok or "{" in tok or "..." in tok:
            continue
        if not re.fullmatch(r"[./A-Za-z0-9_-]+", tok):
            continue
        if not is_relative_path(tok):
            continue
        tt = tok.rstrip(".,;:)")
        if not resolve_candidates(f, tt):
            errors.append(f"{rel}: backticked relative path does not resolve: {tok}")
    # (b) citations of docs/... paths
    for m in CITE.finditer(text):
        cite = m.group(1)
        if cite.startswith("private/"):
            continue
        if "release-notes/" in cite:
            continue
        crate = rel.split("/")[0]
        d = posixpath.dirname(rel)
        cands = [cite, f"{crate}/{cite}", posixpath.normpath(posixpath.join(d, cite))]
        if any((ROOT / c).exists() for c in cands):
            continue
        errors.append(f"{rel}: citation does not resolve: {cite}")


def check_rust(f: Path, errors: list[str]) -> None:
    text = f.read_text(encoding="utf-8", errors="replace")
    rel = str(f.relative_to(ROOT))
    cr = crate_root(f)
    for line in text.splitlines():
        s = line.strip()
        if not s.startswith("//"):
            continue
        # (a) relative markdown links in comments
        line_no_code = re.sub(r"`[^`]*`", "", line)
        for m in MD_LINK.finditer(line_no_code):
            tgt = m.group(1) or m.group(2)
            if not tgt:
                continue
            if re.match(r"^[a-z][a-z0-9+.-]*:|^#|^/", tgt):
                continue
            path = tgt.split("#")[0].split("?")[0]
            if not path:
                continue
            if "::" in path:
                continue
            base = path.split("/")[-1]
            if "/" not in path and "." not in base:
                continue
            resolved = (f.parent / path)
            try:
                resolved = resolved.resolve()
            except OSError:
                pass
            if not resolved.exists():
                errors.append(f"{rel}: relative Markdown link does not resolve: {tgt}")
        # (a) backticked relative repo paths in comments
        for m in BACKTICK.finditer(line):
            tok = m.group(1).strip()
            if not tok or " " in tok:
                continue
            if tok.startswith("http") or tok.startswith("#"):
                continue
            if "*" in tok or "<" in tok or ">" in tok or "{" in tok or "..." in tok:
                continue
            if not re.fullmatch(r"[./A-Za-z0-9_-]+", tok):
                continue
            if not is_relative_path(tok):
                continue
            tt = tok.rstrip(".,;:)")
            cands = [f.parent / tt, ROOT / tt, cr / tt]
            if any(c.exists() for c in cands):
                continue
            errors.append(f"{rel}: backticked relative path does not resolve: {tok}")
        # (b) citations of docs/... paths in comments
        for m in CITE.finditer(line):
            cite = m.group(1)
            if cite.startswith("private/"):
                continue
            if "release-notes/" in cite:
                continue
            d = posixpath.dirname(rel)
            cands = [cite, f"{rel.split('/')[0]}/{cite}", posixpath.normpath(posixpath.join(d, cite))]
            if any((ROOT / c).exists() for c in cands):
                continue
            errors.append(f"{rel}: citation does not resolve: {cite}")


# ------------------------------------------- places and links (checks 3 to 7)

REPO_URL = re.compile(
    r"https://(?:github\.com/fishloa/rust-broadcast/(?:blob|tree)|raw\.githubusercontent\.com/fishloa/rust-broadcast)"
    r"/main(?:/([^\s)\"'<>`#\]]*))?(?:#([^\s)\"'<>`\]]*))?"
)
DOCS_RS_URL = re.compile(r"https://docs\.rs/([A-Za-z0-9_-]+)(?:/latest(?:/([^\s)\"'<>`#\]]*))?)?(?:#([^\s)\"'<>`\]]*))?")
INCLUDE = re.compile(r"doc\s*=\s*include_str!\(\s*\"([^\"]+\.md)\"\s*\)")
INLINE_LINK = re.compile(r"\[(?:[^\[\]]|\[[^\[\]]*\])*\]\(\s*<?([^)\s>]+)>?(?:\s+\"[^\"]*\")?\s*\)")
LINK_DEFINITION = re.compile(r"^ {0,3}\[([^\]]+)\]:\s*<?(\S+?)>?\s*$", re.M)
DEF_LINE = re.compile(r"^ {0,3}\[([^\]]+)\]:\s*<?(\S+?)>?\s*$")
RUSTDOC_LINKS = "rustdoc-links.md"
INTRA_DOC = re.compile(r"(?<![\]\w!])\[(`[^`\]]+`)\](?![\[(:])")
FENCE = re.compile(r"^ {0,3}(`{3,}|~{3,}).*?^ {0,3}\1[`~]*\s*$", re.M | re.S)
CODE_SPAN = re.compile(r"(`+)(?!`).+?(?<!`)\1(?!`)", re.S)
HEADING = re.compile(r"^ {0,3}#{1,6}\s+(.*?)\s*#*\s*$", re.M)
HTML_ID = re.compile(r"<[^>]*\b(?:id|name)=\"([^\"]+)\"")
FILE_NAME = re.compile(r"\.(?:md|rs|toml|json|py|sh|yml|html|txt|xml)$")
SCHEME = re.compile(r"^[a-zA-Z][a-zA-Z0-9+.-]*:(?!:)")
CONTRIBUTOR_PAGE = "<!-- audience: contributors -->"
RECORDS = ("docs/history/", "docs/release-notes/", "docs/superpowers/")
WORKSPACE = "docs"
DEBT: frozenset[str] = frozenset()


def without_code(text: str) -> str:
    return CODE_SPAN.sub("", FENCE.sub("", text))


def heading_text(raw: str) -> str:
    raw = re.sub(r"!?\[([^\]]*)\](?:\([^)]*\)|\[[^\]]*\])", r"\1", raw)
    raw = re.sub(r"<[^>]+>", "", raw)
    return re.sub(r"[`*]", "", raw)


def github_slug(text: str) -> str:
    return re.sub(r"[^\w\- ]", "", text.lower()).replace(" ", "-")


def rustdoc_slug(text: str) -> str:
    kept = (c.lower() if c.isascii() else c for c in text if c.isalnum() or c in "-_ ")
    return "".join(kept).replace(" ", "-")


def anchors(text: str, slug) -> set[str]:
    text = FENCE.sub("", text)
    found = set(HTML_ID.findall(text))
    seen: dict[str, int] = {}
    for raw in HEADING.findall(text):
        name = slug(heading_text(raw))
        count = seen.get(name, 0)
        seen[name] = count + 1
        found.add(f"{name}-{count}" if count else name)
    return found


def link_targets(text: str) -> list[str]:
    prose = without_code(text)
    return INLINE_LINK.findall(prose) + [t for _, t in LINK_DEFINITION.findall(prose)]


def is_file_link(target: str) -> bool:
    """A relative link to a file, as opposed to a URL, an anchor or a Rust path."""
    if SCHEME.match(target) or target.startswith("#") or "::" in target or "@" in target:
        return False
    path = target.split("#")[0]
    return "/" in path or bool(FILE_NAME.search(path))


def doc_text(source: str) -> str:
    """The rendered comments of a Rust file, one paragraph break between blocks."""
    lines = []
    for line in source.splitlines():
        m = re.match(r"\s*//(?:!|/(?!/)) ?(.*)", line)
        lines.append(m.group(1) if m else "")
    return "\n".join(lines)


def rustdoc_includes(source: str) -> list[str]:
    """The Markdown files a Rust file shows in rustdoc; doctest-only ones are not shown."""
    found = []
    for m in INCLUDE.finditer(source):
        before = source[: m.start()].rstrip("# [!(")
        attribute = source[source.rfind("\n", 0, m.start()) + 1 : m.start()]
        previous = before.splitlines()[-1] if before else ""
        if "doctest" in attribute or "doctest" in previous:
            continue
        found.append(m.group(1))
    return found


class Tree:
    """The tracked files, read once."""

    def __init__(self, root: Path) -> None:
        self.root = root
        self.files = set(tracked())
        self.texts: dict[str, str] = {}
        self.slugs: dict[tuple[str, str], set[str]] = {}
        self.crates = self._crates()

    def _crates(self) -> dict[str, dict]:
        """directory -> manifest, for every workspace member."""
        manifest = self.root / "Cargo.toml"
        if not manifest.is_file():
            return {}
        members = tomllib.loads(manifest.read_text()).get("workspace", {}).get("members", [])
        return {
            m: tomllib.loads((self.root / m / "Cargo.toml").read_text())
            for m in members
            if (self.root / m / "Cargo.toml").is_file()
        }

    def text(self, rel: str) -> str:
        if rel not in self.texts:
            self.texts[rel] = (self.root / rel).read_text(encoding="utf-8", errors="replace")
        return self.texts[rel]

    def anchors(self, rel: str, slug) -> set[str]:
        key = (rel, slug.__name__)
        if key not in self.slugs:
            self.slugs[key] = anchors(self.text(rel), slug)
        return self.slugs[key]

    def crate_of(self, rel: str) -> str | None:
        owners = [c for c in self.crates if rel.startswith(c + "/")]
        return max(owners, key=len) if owners else None

    def exists(self, rel: str) -> bool:
        return (self.root / rel).exists()


def is_record(rel: str) -> bool:
    return rel.startswith(RECORDS) or rel.endswith("CHANGELOG.md")


def repo_target(target: str, page: str) -> tuple[str, str] | None:
    """(path in the repository, anchor) of a link on `page`, or None."""
    m = REPO_URL.match(target)
    if m:
        return unquote(m.group(1) or "").rstrip("/."), m.group(2) or ""
    if SCHEME.match(target) or target.startswith("/"):
        return None
    path, _, anchor = target.partition("#")
    if not path:
        return page, anchor
    return posixpath.normpath(posixpath.join(posixpath.dirname(page), unquote(path))), anchor


def anchor_is_missing(tree: Tree, path: str, anchor: str) -> bool:
    if not anchor or not path.endswith(".md") or path not in tree.files:
        return False
    return unquote(anchor) not in tree.anchors(path, github_slug)


def check_repo_urls(tree: Tree, rel: str, text: str) -> list[str]:
    out = []
    for m in REPO_URL.finditer(text):
        path, anchor = repo_target(m.group(0), rel)
        if path and not tree.exists(path):
            out.append(f"{rel}: GitHub URL names no file: {m.group(0)}")
        elif anchor_is_missing(tree, path, anchor):
            out.append(f"{rel}: GitHub URL names no heading: {m.group(0)}")
    return out


def check_docs_rs(tree: Tree, rel: str, text: str, built: Path | None) -> list[str]:
    names = {manifest["package"]["name"]: d for d, manifest in tree.crates.items()}
    out = []
    for m in DOCS_RS_URL.finditer(text):
        crate, path, anchor = m.group(1), (m.group(2) or "").rstrip("."), m.group(3)
        if crate not in names or not path:
            continue
        lib = tree.crates[names[crate]].get("lib", {}).get("name", crate.replace("-", "_"))
        if path.split("/")[0] != lib:
            out.append(f"{rel}: docs.rs URL does not start with `{lib}/`: {m.group(0)}")
            continue
        if built is None:
            continue
        page = built / path
        if page.is_dir():
            page = page / "index.html"
        if not page.is_file():
            out.append(f"{rel}: docs.rs URL names no item: {m.group(0)}")
        elif anchor and f'id="{unquote(anchor)}"' not in page.read_text(encoding="utf-8"):
            out.append(f"{rel}: docs.rs URL names no anchor of its page: {m.group(0)}")
    return out


def check_anchors(tree: Tree, rel: str) -> list[str]:
    out = []
    for target in link_targets(tree.text(rel)):
        if REPO_URL.match(target):
            continue
        found = repo_target(target, rel)
        if found and anchor_is_missing(tree, *found):
            out.append(f"{rel}: anchor names no heading: {target}")
    return out


def excluded_from_package(manifest: dict, path: str) -> bool:
    def matches(pattern: str) -> bool:
        pattern = pattern.lstrip("/").rstrip("/")
        return fnmatch.fnmatch(path, pattern) or path.startswith(pattern + "/") or (
            "/" not in pattern and fnmatch.fnmatch(posixpath.basename(path), pattern)
        )

    package = manifest["package"]
    excluded = False
    for pattern in package.get("exclude", []):
        negated = pattern.startswith("!")
        if matches(pattern.lstrip("!")):
            excluded = not negated
    if "include" in package:
        return not any(matches(p) for p in package["include"])
    return excluded


def check_included_page(tree: Tree, source: str, crate: str, rel: str) -> list[str]:
    out = []
    if not rel.startswith(crate + "/"):
        return [f"{source}: rustdoc includes a file outside the crate: {rel}"]
    if not tree.exists(rel):
        return [f"{source}: rustdoc includes a missing file: {rel}"]
    if excluded_from_package(tree.crates[crate], rel.removeprefix(crate + "/")):
        out.append(f"{source}: rustdoc includes a file the package excludes: {rel}")
    if rel.endswith("/docs/" + RUSTDOC_LINKS):
        return out
    text = tree.text(rel)
    prose = without_code(text)
    for target in link_targets(text):
        if is_file_link(target):
            out.append(f"{rel}: relative link is dead on docs.rs: {target}")
        elif "::" in target:
            out.append(f"{rel}: intra-doc link is dead on GitHub: {target}")
        elif target.startswith("#") and target[1:] not in tree.anchors(rel, rustdoc_slug):
            out.append(f"{rel}: anchor is dead on docs.rs: {target}")
    defined = {name for name, _ in LINK_DEFINITION.findall(prose)}
    for name in INTRA_DOC.findall(FENCE.sub("", text)):
        if name not in defined:
            out.append(f"{rel}: intra-doc link is dead on GitHub: [{name}]")
    return out


def check_rustdoc_link_references(
    tree: Tree, rel: str, text: str, shown: set[str], names: set[str], links_rel: str
) -> list[str]:
    """Rule 8: links to a rustdoc page of this crate are reference definitions named in rustdoc-links.md."""
    out = []
    for line in without_code(text).splitlines():
        m = DEF_LINE.match(line)
        if m:
            name, target = m.group(1), m.group(2)
            found = repo_target(target, rel)
            if found and found[0] in shown and name not in names:
                out.append(f"{rel}: reference definition `{name}` is not defined in {links_rel}")
            continue
        for m in REPO_URL.finditer(line):
            found = repo_target(m.group(0), rel)
            if found and found[0] in shown:
                out.append(f"{rel}: GitHub URL to a rustdoc page is not a reference definition: {m.group(0)}")
    return out


def reached_from(tree: Tree, start: list[tuple[str, str]]) -> set[str]:
    """Every file linked from the (page, text) pairs, directly or through Markdown pages."""
    seen: set[str] = set()
    todo = list(start)
    while todo:
        page, text = todo.pop()
        for target in link_targets(text):
            found = repo_target(target, page)
            if not found or found[0] in seen or found[0] not in tree.files:
                continue
            seen.add(found[0])
            if found[0].endswith(".md"):
                todo.append((found[0], tree.text(found[0])))
    return seen


def check_crate(tree: Tree, crate: str, sources: dict[str, str]) -> list[str]:
    out = []
    readme = f"{crate}/README.md"
    if readme in tree.files and tree.crates[crate]["package"].get("publish") is not False:
        for target in link_targets(tree.text(readme)):
            if is_file_link(target):
                out.append(f"{readme}: relative link in a crate README, write the full URL: {target}")
    included: dict[str, str] = {}
    rustdoc_pages = []
    for rel, source in sources.items():
        shown = doc_text(source)
        rustdoc_pages.append((rel, shown))
        for target in link_targets(shown):
            if is_file_link(target):
                out.append(f"{rel}: relative link is dead on docs.rs: {target}")
        for name in rustdoc_includes(source):
            page = posixpath.normpath(posixpath.join(posixpath.dirname(rel), name))
            included.setdefault(page, rel)
    links_rel = f"{crate}/docs/{RUSTDOC_LINKS}"
    names = {name for name, _ in LINK_DEFINITION.findall(tree.text(links_rel))} if tree.exists(links_rel) else set()
    shown_pages = {p for p in included if not p.endswith("/docs/" + RUSTDOC_LINKS)}
    if readme in tree.files:
        shown_pages.add(readme)
    for page, source in included.items():
        out += check_included_page(tree, source, crate, page)
        if not page.endswith("/docs/" + RUSTDOC_LINKS) and tree.exists(page):
            out += check_rustdoc_link_references(tree, page, tree.text(page), shown_pages, names, links_rel)
    if readme in tree.files:
        out += check_rustdoc_link_references(tree, readme, tree.text(readme), shown_pages, names, links_rel)
    for rel, source in sources.items():
        out += check_rustdoc_link_references(tree, rel, doc_text(source), shown_pages, names, links_rel)
    pages = [
        f for f in tree.files
        if f.startswith(f"{crate}/docs/") and f.endswith(".md") and not f.endswith("/docs/" + RUSTDOC_LINKS)
    ]
    if not pages:
        return out
    from_readme = reached_from(tree, [(readme, tree.text(readme))]) if readme in tree.files else set()
    included_texts = [(p, tree.text(p)) for p in included if p in tree.files]
    from_rustdoc = set(included) | reached_from(tree, rustdoc_pages + included_texts)
    for page in sorted(pages):
        if page not in from_readme:
            out.append(f"{page}: not reached from {readme}")
        if CONTRIBUTOR_PAGE not in tree.text(page) and page not in from_rustdoc:
            out.append(f"{page}: not reached from the crate's rustdoc")
    return out


def check_places(root: Path, built: Path | None) -> dict[str, list[str]]:
    """Findings of checks 3 to 7, by crate directory; the rest under WORKSPACE."""
    tree = Tree(root)
    found: dict[str, list[str]] = {}
    sources: dict[str, dict[str, str]] = {c: {} for c in tree.crates}
    for rel in sorted(tree.files):
        if is_record(rel) or not tree.exists(rel):
            continue
        crate = tree.crate_of(rel)
        if rel.endswith(".md"):
            text = tree.text(rel)
            out = check_anchors(tree, rel)
        elif rel.endswith(".rs") and crate and rel.startswith(f"{crate}/src/"):
            source = tree.text(rel)
            sources[crate][rel] = source
            text, out = doc_text(source), []
        else:
            continue
        out += check_repo_urls(tree, rel, text) + check_docs_rs(tree, rel, text, built)
        found.setdefault(crate or WORKSPACE, []).extend(out)
    for crate, files in sources.items():
        found.setdefault(crate, []).extend(check_crate(tree, crate, files))
    return {c: list(dict.fromkeys(f)) for c, f in found.items() if f}


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description="Check documentation links.")
    ap.add_argument("--rustdoc", type=Path, help="built documentation, e.g. target/doc")
    ap.add_argument("--crate", help="only this crate directory, with DEBT counted as failure")
    args = ap.parse_args(argv or [])
    if args.rustdoc and not args.rustdoc.is_dir():
        print(f"check-doc-links: no such directory: {args.rustdoc}", file=sys.stderr)
        return 1
    if not tracked():
        print("check-doc-links: git tracks no file here", file=sys.stderr)
        return 1
    places = check_places(ROOT, args.rustdoc)
    if args.crate:
        for finding in places.get(args.crate, []):
            print("  " + finding, file=sys.stderr)
        return 1 if places.get(args.crate) else 0
    errors: list[str] = []
    for f in scan_files():
        try:
            check_markdown(f, errors)
        except (OSError, UnicodeDecodeError):
            continue
    for f in (ROOT / r for r in tracked() if r.endswith(".rs")):
        try:
            check_rust(f, errors)
        except (OSError, UnicodeDecodeError):
            continue
    for crate, findings in sorted(places.items()):
        if crate not in DEBT:
            errors += findings
            continue
        print(f"{crate}: {len(findings)} known finding(s), see DEBT:")
        for finding in findings:
            print("  " + finding)
    # Without the built documentation a crate can look clean and not be.
    if args.rustdoc:
        errors += [f"{c}: no finding left, take it out of DEBT" for c in sorted(DEBT - set(places))]
    if errors:
        print("check-doc-links: FAILED", file=sys.stderr)
        for e in errors:
            print("  " + e, file=sys.stderr)
        return 1
    print(f"check-doc-links: ok")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
