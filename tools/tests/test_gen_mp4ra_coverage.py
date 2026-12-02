"""Guard tests for tools/gen-mp4ra-coverage.py --check."""

import os
import pathlib
import shutil
import subprocess
import sys

import pytest

ROOT = pathlib.Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "tools" / "gen-mp4ra-coverage.py"
REGISTRY = ROOT / "private" / "specs-verified" / "mpeg" / "isobmff" / "mp4ra"
SCRATCH = ROOT / ".delegate" / "scratch" / "mp4ra-check-test"
GENERATED = ("isobmff/src/coverage/mp4ra.rs", "isobmff/README.md")


def _require_registry() -> None:
    if REGISTRY.is_dir():
        return
    message = f"private registry tables not checked out: {REGISTRY}"
    if os.environ.get("REQUIRE_PRIVATE_FIXTURES") == "1":
        pytest.fail(message)
    pytest.skip(message)


def _copy_tree(name: str) -> pathlib.Path:
    target = SCRATCH / name
    shutil.rmtree(target, ignore_errors=True)
    for rel in GENERATED:
        (target / rel).parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(ROOT / rel, target / rel)
    return target


def _check(target: pathlib.Path) -> subprocess.CompletedProcess:
    return subprocess.run(
        [sys.executable, "-I", str(SCRIPT), "--check", "--target-root", str(target)],
        capture_output=True,
        text=True,
        cwd=ROOT,
    )


def test_check_on_stale_file_fails_and_does_not_write():
    _require_registry()
    target = _copy_tree("stale")
    stale = target / GENERATED[0]
    stale.write_text(stale.read_text() + "// stale\n", encoding="utf-8")
    before = stale.read_bytes()
    done = _check(target)
    assert done.returncode != 0
    assert "// stale" in done.stdout
    assert stale.read_bytes() == before
    shutil.rmtree(target)


def test_check_on_up_to_date_copy_passes_and_does_not_write():
    _require_registry()
    target = _copy_tree("fresh")
    before = {rel: (target / rel).read_bytes() for rel in GENERATED}
    done = _check(target)
    assert done.returncode == 0, done.stdout + done.stderr
    assert {rel: (target / rel).read_bytes() for rel in GENERATED} == before
    shutil.rmtree(target)
