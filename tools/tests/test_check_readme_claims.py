"""Self-test for tools/check-readme-claims.py (#4797)."""

import importlib.util
import pathlib

import pytest

TOOLS = pathlib.Path(__file__).parents[1]
spec = importlib.util.spec_from_file_location("check_readme_claims", TOOLS / "check-readme-claims.py")
claims = importlib.util.module_from_spec(spec)
spec.loader.exec_module(claims)


@pytest.fixture()
def ws(tmp_path):
    (tmp_path / "docs").mkdir()
    (tmp_path / "docs" / "crates-index.toml").write_text(
        '[crate.demo]\nsummary = "demo"\n'
    )
    crate = tmp_path / "demo"
    crate.mkdir()
    (crate / "Cargo.toml").write_text(
        '[package]\nname = "demo"\n[features]\nstd = []\nserver = []\n'
        '[dependencies]\nserde = { version = "1", optional = true }\n'
    )
    (crate / "src").mkdir()
    (crate / "src" / "lib.rs").write_text('#![cfg_attr(not(feature = "std"), no_std)]\n')
    (crate / "README.md").write_text(
        "The `server` feature and serde as an optional dependency.\n"
        "The crate is `no_std` without `std`. The workspace has 1 crate.\n"
    )
    (tmp_path / "README.md").write_text(
        "| [`demo`](demo/) | A demo (feature `server`) | 1 crate |\n"
    )
    (tmp_path / "CLAUDE.md").write_text(
        "- **dash-runtime** over `broadcast-dash`'s MPD model and parser.\n"
    )
    (tmp_path / "docs" / "migration-notes-downstream.md").write_text(
        "Status: SHIPPED\n"
    )
    (tmp_path / "rtmp-runtime").mkdir()
    (tmp_path / "rtmp-runtime" / "Cargo.toml").write_text('[package]\nname = "rtmp-runtime"\n')
    (tmp_path / "rtmp-runtime" / "README.md").write_text("Both ends.\n")
    return tmp_path


def test_clean_workspace_passes(ws):
    assert claims.check(ws) == []


def test_missing_feature_is_reported(ws):
    readme = ws / "demo" / "README.md"
    readme.write_text(readme.read_text().replace("`server` feature", "feature `missing`"))
    problems = claims.check(ws)
    assert len(problems) == 1, problems
    assert all("has feature `missing`" in p for p in problems)


def test_optional_dependency_is_an_implicit_feature(ws):
    readme = ws / "demo" / "README.md"
    readme.write_text(readme.read_text().replace("`server` feature", "feature `serde`"))
    assert claims.check(ws) == []


def test_nostd_claim_needs_crate_root_attribute(ws):
    (ws / "demo" / "src" / "lib.rs").write_text("#![forbid(unsafe_code)]\n")
    problems = claims.check(ws)
    assert len(problems) == 1, problems
    assert all("no_std claim" in p for p in problems)


def test_stale_statements_fail(ws):
    (ws / "README.md").write_text(
        "[`rtmp-runtime`](rtmp-runtime/) | Sans-IO RTMP 1.0 ingest (publish) engine\n"
    )
    (ws / "CLAUDE.md").write_text("- **dash-runtime** bounded MPD parser\n")
    (ws / "docs" / "migration-notes-downstream.md").write_text("Status: DRAFT\n")
    problems = claims.check(ws)
    assert len(problems) == 3, problems
    assert any("expected `publish and play`" in p for p in problems)
    assert any("expected `broadcast-dash`" in p for p in problems)
    assert any("expected `Status: SHIPPED`" in p for p in problems)


def test_wrong_crate_count_is_reported(ws):
    readme = ws / "README.md"
    readme.write_text(readme.read_text().replace("1 crate |", "12 crates |"))
    assert any("crate count 12" in p for p in claims.check(ws))
