"""Guard tests for tools/check-doc-links.py."""

import importlib.util
import pathlib
import subprocess
import sys

import pytest

ROOT = pathlib.Path(__file__).resolve().parents[2]
SPEC = importlib.util.spec_from_file_location("check_doc_links", ROOT / "tools" / "check-doc-links.py")
cdl = importlib.util.module_from_spec(SPEC)
sys.modules["check_doc_links"] = cdl
SPEC.loader.exec_module(cdl)

_DOCS = "docs"


def _scratch(tmp_path: pathlib.Path, files: dict[str, str]) -> None:
    subprocess.run(["git", "init", "-q"], cwd=tmp_path, check=True)
    for rel, text in files.items():
        p = tmp_path / rel
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text(text, encoding="utf-8")
    subprocess.run(["git", "add", "-A"], cwd=tmp_path, check=True)


def _run(monkeypatch, tmp_path: pathlib.Path) -> int:
    monkeypatch.setattr(cdl, "ROOT", tmp_path)
    return cdl.main()


def test_dangling_link_reported(tmp_path, monkeypatch) -> None:
    _scratch(tmp_path, {_DOCS + "/good.md": "see [x](missing.md)\n"})
    assert _run(monkeypatch, tmp_path) == 1


def test_dangling_citation_reported(tmp_path, monkeypatch) -> None:
    _scratch(tmp_path, {_DOCS + "/good.md": "see " + _DOCS + "/missing.md\n"})
    assert _run(monkeypatch, tmp_path) == 1


def test_good_passes(tmp_path, monkeypatch) -> None:
    _scratch(
        tmp_path,
        {
            _DOCS + "/good.md": "see [x](exists.md)\nsee " + _DOCS + "/exists.md\n",
            _DOCS + "/exists.md": "hi\n",
        },
    )
    assert _run(monkeypatch, tmp_path) == 0


_REPO = "https://github.com/fishloa/rust-broadcast/blob/main/"
_DOCS_RS = "https://docs.rs/my-crate/latest/"
_WORKSPACE = '[workspace]\nmembers = ["my-crate"]\n'
_MANIFEST = '[package]\nname = "my-crate"\nversion = "0.1.0"\n'


def _crate(**changed: str) -> dict[str, str]:
    """A workspace of one crate whose one page is reached from both places."""
    files = {
        "Cargo.toml": _WORKSPACE,
        "my-crate/Cargo.toml": _MANIFEST,
        "my-crate/README.md": f"# My crate\n\n[page][page]\n\n[page]: {_REPO}my-crate/docs/PAGE.md\n",
        "my-crate/docs/PAGE.md": "# Page\n\n## A `b` (c)\n\n[up](#a-b-c)\n",
        "my-crate/docs/rustdoc-links.md": "[page]: crate::page\n",
        "my-crate/src/lib.rs": '//! Text.\n#[cfg(doc)]\n#[doc = include_str!("../docs/rustdoc-links.md")]\n#[doc = include_str!("../docs/PAGE.md")]\npub mod page {}\n',
    }
    names = {"manifest": "Cargo.toml", "readme": "README.md", "page": "docs/PAGE.md", "links": "docs/rustdoc-links.md", "lib": "src/lib.rs"}
    for key, text in changed.items():
        files[f"my-crate/{names[key]}"] = text
    return files


def _findings(monkeypatch, tmp_path, files: dict[str, str], built: pathlib.Path | None = None) -> list[str]:
    _scratch(tmp_path, files)
    monkeypatch.setattr(cdl, "ROOT", tmp_path)
    return [f for found in cdl.check_places(tmp_path, built).values() for f in found]


def test_a_well_linked_crate_passes(tmp_path, monkeypatch) -> None:
    assert _findings(monkeypatch, tmp_path, _crate()) == []


@pytest.mark.parametrize(
    ("changed", "expected"),
    [
        ({"lib": f"//! [x]({_REPO}my-crate/gone.md)\n"}, "GitHub URL names no file"),
        ({"lib": f"//! [x]({_REPO}my-crate/docs/PAGE.md#gone)\n"}, "GitHub URL names no heading"),
        ({"lib": f"//! [x]({_REPO.replace('blob', 'tree')}gone)\n"}, "GitHub URL names no file"),
        ({"readme": f"[x]({_REPO}my-crate/docs/PAGE.md)\n[y](#gone)\n"}, "anchor names no heading"),
        ({"readme": "[x](docs/PAGE.md)\n"}, "relative link in a crate README"),
        ({"readme": "[x][p]\n\n[p]: docs/PAGE.md\n"}, "relative link in a crate README"),
        ({"lib": "//! [x](../docs/PAGE.md)\n"}, "src/lib.rs: relative link is dead on docs.rs"),
        ({"lib": "/// See [the\n/// page](../README.md).\npub fn f() {}\n"}, "src/lib.rs: relative link is dead on docs.rs"),
        ({"page": "[x](../README.md)\n"}, "PAGE.md: relative link is dead on docs.rs"),
        ({"page": "[x](crate::Thing)\n"}, "intra-doc link is dead on GitHub"),
        ({"page": "See [`Thing`].\n"}, "intra-doc link is dead on GitHub"),
        ({"page": "# \u00c9t\u00c9\n\n[x](#\u00e9t\u00e9)\n"}, "anchor is dead on docs.rs"),
        ({"manifest": _MANIFEST + 'exclude = ["docs/**"]\n'}, "the package excludes"),
        ({"manifest": _MANIFEST + 'include = ["src/**"]\n'}, "the package excludes"),
        ({"lib": '#[doc = include_str!("../../README.md")]\npub mod page {}\n'}, "outside the crate"),
        ({"lib": '#[doc = include_str!("../docs/GONE.md")]\npub mod page {}\n'}, "includes a missing file"),
        ({"lib": "//! [x](https://docs.rs/my-crate/latest/other/)\n"}, "does not start with `my_crate/`"),
        ({"readme": "# My crate\n"}, "PAGE.md: not reached from my-crate/README.md"),
        ({"lib": "//! Text.\n"}, "PAGE.md: not reached from the crate's rustdoc"),
        (
            {"lib": '#[cfg(doctest)]\n#[doc = include_str!("../docs/PAGE.md")]\nstruct D;\n'},
            "PAGE.md: not reached from the crate's rustdoc",
        ),
    ],
)
def test_each_dead_link_is_reported(tmp_path, monkeypatch, changed, expected) -> None:
    found = _findings(monkeypatch, tmp_path, _crate(**changed))
    assert any(expected in f for f in found), found


def test_an_inline_link_to_a_rustdoc_page_is_reported(tmp_path, monkeypatch) -> None:
    readme = f"# My crate\n\n[page]({_REPO}my-crate/docs/PAGE.md)\n"
    found = _findings(monkeypatch, tmp_path, _crate(readme=readme))
    assert any("not a reference definition" in f for f in found), found


def test_a_reference_definition_missing_from_rustdoc_links_is_reported(tmp_path, monkeypatch) -> None:
    found = _findings(monkeypatch, tmp_path, _crate(links="[other]: crate::page\n"))
    assert any("reference definition `page` is not defined in my-crate/docs/rustdoc-links.md" in f for f in found), found


def test_a_doc_comment_link_to_a_rustdoc_page_is_reported(tmp_path, monkeypatch) -> None:
    lib = _crate()["my-crate/src/lib.rs"] + f"/// [page]({_REPO}my-crate/docs/PAGE.md)\npub fn f() {{}}\n"
    found = _findings(monkeypatch, tmp_path, _crate(lib=lib))
    assert any("not a reference definition" in f for f in found), found


def test_a_contributor_page_needs_only_the_readme(tmp_path, monkeypatch) -> None:
    files = _crate(page="<!-- audience: contributors -->\n# Page\n", lib="//! Text.\n")
    assert _findings(monkeypatch, tmp_path, files) == []


def test_code_rust_paths_and_records_are_not_links(tmp_path, monkeypatch) -> None:
    files = _crate()
    files["my-crate/src/lib.rs"] += "/// `[a](b/c.md)` and [T](crate::T), [`T`](Self::t).\n/// ```text\n/// [a](b/c.md)\n/// ```\npub fn f() {}\n"
    files["my-crate/CHANGELOG.md"] = f"[x]({_REPO}gone.md)\n"
    assert _findings(monkeypatch, tmp_path, files) == []


@pytest.mark.parametrize(
    ("url", "expected"),
    [
        ("my_crate/", None),
        ("my_crate/struct.Thing.html", None),
        ("my_crate/struct.Thing.html#method.new", None),
        ("my_crate/struct.Gone.html", "names no item"),
        ("my_crate/gone/", "names no item"),
        ("my_crate/struct.Thing.html#method.gone", "names no anchor"),
    ],
)
def test_docs_rs_urls_name_built_items(tmp_path, monkeypatch, url, expected) -> None:
    built = tmp_path / "target" / "doc"
    (built / "my_crate").mkdir(parents=True)
    (built / "my_crate" / "index.html").write_text("")
    (built / "my_crate" / "struct.Thing.html").write_text('<section id="method.new">')
    found = _findings(monkeypatch, tmp_path, _crate(lib=_crate()["my-crate/src/lib.rs"] + f"//! [x]({_DOCS_RS}{url})\n"), built)
    assert (found == []) if expected is None else (len(found) == 1 and expected in found[0]), found


def test_debt_is_printed_and_must_shrink(tmp_path, monkeypatch, capsys) -> None:
    built = tmp_path / "target" / "doc"
    built.mkdir(parents=True)
    _scratch(tmp_path, _crate(readme="# My crate\n"))
    monkeypatch.setattr(cdl, "ROOT", tmp_path)
    monkeypatch.setattr(cdl, "DEBT", frozenset())
    assert cdl.main() == 1
    monkeypatch.setattr(cdl, "DEBT", frozenset({"my-crate"}))
    assert cdl.main() == 0
    assert "not reached" in capsys.readouterr().out
    assert cdl.main(["--crate", "my-crate"]) == 1
    (tmp_path / "my-crate/README.md").write_text(_crate()["my-crate/README.md"])
    assert cdl.main() == 0
    assert cdl.main(["--rustdoc", str(built)]) == 1


def test_committed_tree_passes() -> None:
    assert cdl.main() == 0
