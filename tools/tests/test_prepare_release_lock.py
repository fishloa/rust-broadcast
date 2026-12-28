"""Issue #5015: `tools/prepare-release.py` step 4d must rewrite the workspace
members' `version` lines in Cargo.lock directly, never by re-resolving with an
unlocked `cargo metadata`.

The real lock carries several windows-sys entries (0.52.0, 0.61.2 and 0.101.0),
kept apart by the MSRV-compatible resolver; an unlocked re-resolution against
the current tree floated one of them and the guard then rejected the diff.
These tests copy the REAL Cargo.lock and the member manifests into a scratch
tree, bump a member's version, run the script's refresh function, and assert
only that member's version line changed while `cargo metadata --locked
--offline` still passes on the scratch workspace.
"""

import importlib.util
import os
import pathlib
import re
import shutil
import subprocess
import tomllib

import pytest

REPO = pathlib.Path(__file__).parents[2]
SCRIPT = REPO / "tools" / "prepare-release.py"
LOCK = REPO / "Cargo.lock"


def _load(path=SCRIPT):
    spec = importlib.util.spec_from_file_location("prepare_release_under_test", path)
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


def _tool_fixture(tmp_path, monkeypatch, script=SCRIPT):
    """A scratch tree holding the real Cargo.lock, root manifest, every
    member's manifest, the explicit target stubs and empty `src` dirs -- enough
    for `cargo metadata --locked --offline` (the lock carries every third-party
    pin)."""
    root = tmp_path / "ws"
    root.mkdir()
    for rel in ("Cargo.toml", "Cargo.lock"):
        shutil.copy2(REPO / rel, root / rel)
    for manifest in sorted(REPO.glob("*/*/Cargo.toml")) + sorted(REPO.glob("*/Cargo.toml")):
        rel = manifest.relative_to(REPO)
        target = root / rel
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(manifest, target)
    ws = tomllib.loads((root / "Cargo.toml").read_text())
    members = ws.get("workspace", {}).get("members", [])
    for member in members:
        src = root / member / "src"
        src.mkdir(parents=True, exist_ok=True)
        (src / "lib.rs").write_text("")
    for member in members:
        for kind, paths in _explicit_targets(REPO / member / "Cargo.toml"):
            for p in paths:
                dest = root / member / p
                dest.parent.mkdir(parents=True, exist_ok=True)
                dest.write_text("fn main() {}\n" if kind in ("bin", "example", "bench") else "")
    mod = _load(script)
    monkeypatch.setattr(mod, "ROOT", root)
    return mod, root


def _explicit_targets(manifest: pathlib.Path):
    data = tomllib.loads(manifest.read_text())
    base = manifest.parent
    for kind in ("bin", "test", "bench", "example"):
        for entry in data.get(kind, []):
            path = entry.get("path") or f"{kind}s/{entry['name']}.rs"
            if kind == "bin":
                path = entry.get("path") or f"src/bin/{entry['name']}.rs"
            yield kind, [path]


def _bump_package_version(manifest: pathlib.Path) -> tuple[str, str]:
    text = manifest.read_text()
    m = re.search(r'^(version\s*=\s*)"([^"]+)"', text, re.M)
    parts = m.group(2).split(".")
    new = ".".join(parts[:2] + [str(int(parts[2]) + 1)])
    manifest.write_text(text[: m.start(2)] + new + text[m.end(2) :])
    return m.group(2), new


def _changed_lines(old: str, new: str) -> list[tuple[str, str]]:
    a, b = old.splitlines(), new.splitlines()
    assert len(a) == len(b), "line count changed"
    return [(x, y) for x, y in zip(a, b) if x != y]


def test_real_lock_has_windows_sys_duplicates_and_a_member_is_pickable():
    packages = tomllib.loads(LOCK.read_text())["package"]
    ws = {p["version"] for p in packages if p["name"] == "windows-sys" and "source" in p}
    assert {"0.52.0", "0.61.2"} <= ws, f"windows-sys duplicates expected in the real lock, got {ws}"
    assert any("source" not in p for p in packages)


def test_refresh_lock_edits_only_the_bumped_member_version(tmp_path, monkeypatch):
    mod, root = _tool_fixture(tmp_path, monkeypatch)
    old, new = _bump_package_version(root / "broadcast-core" / "Cargo.toml")
    before = (root / "Cargo.lock").read_text()
    assert f'name = "broadcast-core"\nversion = "{old}"' in before

    assert mod.refresh_lock(True) == 0

    after = (root / "Cargo.lock").read_text()
    changed = _changed_lines(before, after)
    assert changed == [('version = "' + old + '"', 'version = "' + new + '"')], changed
    # the change belongs to broadcast-core's entry, not a lookalike line
    idx = after.index('name = "broadcast-core"')
    assert after[idx : idx + 80].startswith(f'name = "broadcast-core"\nversion = "{new}"')
    assert f'name = "windows-sys"\nversion = "0.52.0"' in after
    assert f'name = "windows-sys"\nversion = "0.61.2"' in after
    assert f'name = "windows-sys"\nversion = "0.101.0"' in after
    assert mod.lock_violations(before, after) == []


def test_refresh_lock_keeps_duplicate_windows_sys_and_passes_locked_metadata(tmp_path, monkeypatch):
    if shutil.which("cargo") is None:
        pytest.skip("cargo not installed")
    mod, root = _tool_fixture(tmp_path, monkeypatch)
    old, new = _bump_package_version(root / "dvb-si" / "Cargo.toml")
    before = (root / "Cargo.lock").read_text()

    assert mod.refresh_lock(True) == 0
    after = (root / "Cargo.lock").read_text()
    assert _changed_lines(before, after) == [('version = "' + old + '"', 'version = "' + new + '"')]

    r = subprocess.run(
        # not --offline: a CI job without a warm cargo cache (Published-dependency
        # consistency) cannot resolve offline; --locked still refuses any lock change
        ["cargo", "metadata", "--locked", "--format-version", "1"],
        cwd=root,
        capture_output=True,
        text=True,
    )
    assert r.returncode == 0, r.stderr
    # the lock still holds every windows-sys entry after the refresh
    pk = tomllib.loads(after)["package"]
    assert {p["version"] for p in pk if p["name"] == "windows-sys" and "source" in p} == {"0.52.0", "0.61.2", "0.101.0"}


def test_refresh_side_lock_edits_only_member_versions(tmp_path, monkeypatch):
    mod = _load()
    root = tmp_path / "ws"
    (root / "dvb-si" / "src").mkdir(parents=True)
    (root / "dvb-si" / "src" / "lib.rs").write_text("")
    shutil.copy2(REPO / "dvb-si" / "Cargo.toml", root / "dvb-si" / "Cargo.toml")
    demo = root / "demo"
    (demo / "src").mkdir(parents=True)
    (demo / "src" / "main.rs").write_text("fn main() {}\n")
    shutil.copy2(REPO / "demo" / "Cargo.toml", demo / "Cargo.toml")
    shutil.copy2(REPO / "demo" / "Cargo.lock", demo / "Cargo.lock")
    monkeypatch.setattr(mod, "ROOT", root)
    old, new = _bump_package_version(root / "dvb-si" / "Cargo.toml")
    before = (demo / "Cargo.lock").read_text()

    assert mod.refresh_side_lock("demo", True, False) == 0

    after = (demo / "Cargo.lock").read_text()
    assert _changed_lines(before, after) == [('version = "' + old + '"', 'version = "' + new + '"')]


def test_refresh_lock_makes_no_cargo_call(tmp_path, monkeypatch):
    """The refresh must not shell out to cargo at all (the old step 4d ran an
    unlocked `cargo metadata`, which is what re-resolved windows-sys)."""
    mod, root = _tool_fixture(tmp_path, monkeypatch)
    _bump_package_version(root / "broadcast-core" / "Cargo.toml")

    def _forbid(*args, **kwargs):
        raise AssertionError(f"refresh must not invoke cargo: {args!r}")

    monkeypatch.setattr(mod.subprocess, "run", _forbid)
    assert mod.refresh_lock(True) == 0
