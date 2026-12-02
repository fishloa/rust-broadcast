"""The MPEG conformance suite (~220 MB of Git LFS media) is fetched once per CI
run, cached under the commit the superproject pins, and restored by the test
shards with the require flag set. The suite is never committed: only the
submodule pointer is tracked."""

import pathlib
import subprocess

import yaml

REPO = pathlib.Path(__file__).parents[2]
CI = yaml.safe_load((REPO / ".github" / "workflows" / "ci.yml").read_text())
ACTION_PATH = REPO / ".github" / "actions" / "mpeg-conformance" / "action.yml"
ACTION = yaml.safe_load(ACTION_PATH.read_text())
ACTION_USES = "./.github/actions/mpeg-conformance"
SUBMODULE = "third_party/mpeg-ff-conformance"
KEY = "mpeg-conformance-v1-${{ steps.pin.outputs.sha }}"
PINNED = "767a5bcb9fa4841d1b3bb0ca112a6e7d4c6bf067"


def _steps(spec):
    return spec.get("steps") or []


def _uses(step, name):
    return step.get("uses") == name


def _consumers():
    for job, spec in CI["jobs"].items():
        for step in _steps(spec):
            if _uses(step, ACTION_USES):
                yield job, step["with"]["mode"]


def test_one_job_prepares_and_the_test_shards_use():
    found = dict()
    for job, mode in _consumers():
        found.setdefault(mode, []).append(job)
    assert found == {"prepare": ["mpeg-conformance"], "use": ["test", "oracles"]}, found


def test_prepare_job_and_users_are_gated_only_by_the_markdown_only_switch():
    gate = "needs.changes.outputs.rust == 'true'"
    jobs = CI["jobs"]
    assert jobs["mpeg-conformance"]["if"] == gate
    assert "mpeg-conformance" in jobs["test"]["needs"]
    assert jobs["test"]["if"] == gate
    assert "mpeg-conformance" in jobs["oracles"]["needs"]
    assert jobs["oracles"]["if"] == gate


def test_the_action_clones_upstream_at_the_pin_with_lfs_only_on_a_cache_miss():
    steps = ACTION["runs"]["steps"]
    (restore,) = [s for s in steps if _uses(s, "actions/cache/restore@v5")]
    (save,) = [s for s in steps if _uses(s, "actions/cache/save@v5")]
    (checkout,) = [s for s in steps if _uses(s, "actions/checkout@v5")]
    assert steps.index(restore) < steps.index(checkout) < steps.index(save)
    assert restore["with"]["key"] == save["with"]["key"] == KEY
    assert restore["with"]["path"] == save["with"]["path"] == "mpeg-conformance/data"
    assert restore["with"]["fail-on-cache-miss"] == "${{ inputs.mode == 'use' }}"
    assert "cache-hit != 'true'" in checkout["if"] and "cache-hit != 'true'" in save["if"]
    assert checkout["with"]["lfs"] is True
    assert checkout["with"]["ref"] == "${{ steps.pin.outputs.sha }}"
    assert checkout["with"]["repository"] == "MPEGGroup/FileFormatConformance"


def test_use_sets_the_path_and_the_require_flag():
    run = "\n".join(str(s.get("run", "")) for s in ACTION["runs"]["steps"])
    assert "MPEG_FF_CONFORMANCE=$GITHUB_WORKSPACE/mpeg-conformance" in run
    assert "REQUIRE_MPEG_CONFORMANCE=1" in run


def test_the_submodule_is_pinned_and_its_url_matches_the_action():
    tree = subprocess.run(
        ["git", "ls-tree", "HEAD", SUBMODULE], cwd=REPO, capture_output=True, text=True, check=True
    ).stdout.split()
    assert tree[0] == "160000" and tree[2] == PINNED
    url = subprocess.run(
        ["git", "config", "-f", ".gitmodules", f"submodule.{SUBMODULE}.url"],
        cwd=REPO,
        capture_output=True,
        text=True,
        check=True,
    ).stdout.strip()
    (checkout,) = [s for s in ACTION["runs"]["steps"] if _uses(s, "actions/checkout@v5")]
    assert url == f"https://github.com/{checkout['with']['repository']}"


def test_only_the_submodule_pointer_and_its_readme_are_tracked():
    tracked = subprocess.run(
        ["git", "ls-files", "-s", "third_party"], cwd=REPO, capture_output=True, text=True, check=True
    ).stdout.splitlines()
    rows = sorted(line.split("\t")[1] + ":" + line.split()[0] for line in tracked)
    assert rows == sorted([f"{SUBMODULE}:160000", "third_party/README.md:100644"]), rows
