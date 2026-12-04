"""Structural pins on the 65 release lanes, the lockstep lane, the pair list and the
plan document: the audit found every one of these unpinned, and a drift in any of
them only shows up LIVE, mid-wave, on an immutable crates.io publish."""

import fnmatch
import importlib.util
import pathlib
import re
import subprocess
import sys

import pytest
import yaml

REPO = pathlib.Path(__file__).parents[2]
WF = REPO / ".github" / "workflows"
PAIRS_FILE = REPO / "docs" / "history" / "release-plan-2026-10.pairs"
TOMBSTONE_PAIRS_FILE = REPO / "docs" / "release-plan-2026-12-04b.pairs"
LANES = sorted(WF.glob("release-*.yml"))
LOCKSTEP = ("dvb-si", "dvb-t2mi", "dvb-bbframe", "dvb-conformance", "dvb-tools")
# Absorbed crate -> absorbing crate. The 2026-10 wave records planned these while
# their directories were gone; the 2026-12-04b tombstone plan gives each one a lane
# again, so the old plan's entries must still be excluded here.
ABSORBED: dict[str, str] = {
    "rtcp-packet": "rtp-packet",
    "tshttp-runtime": "broadcast-client",
    "mp4-emsg": "isobmff",
}
# An absorbing crate that is itself new and has no release lane yet.
UNLANED_ABSORBERS: set[str] = set()
UNRELEASED: set[str] = set()  # lanes staged ahead of owner sign-off; leaves this set when a pairs file plans them


def _crate_dir(name: str) -> pathlib.Path:
    """Tombstones live under tombstones/, everything else at the workspace root."""
    root = REPO / name
    if root.is_dir():
        return root
    return REPO / "tombstones" / name


def _pr():
    spec = importlib.util.spec_from_file_location("prepare_release", REPO / "tools" / "prepare-release.py")
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


def test_side_workspaces_cover_every_committed_side_lock():
    """A side workspace's committed lock records the path members' versions, so a bump
    leaves it stale. The sweep lane builds its lock with --locked, so a stale one fails
    the release outright (issue #2809). Every committed side lock that path-depends on
    members must be driven by SIDE_WORKSPACES; bindings/ consumes published
    crates and have nothing to bump."""
    tracked = subprocess.run(
        ["git", "ls-files", "*Cargo.lock"], cwd=REPO, capture_output=True, text=True, check=True
    ).stdout.split()
    side = {
        path.rsplit("/", 1)[0]
        for path in tracked
        if path != "Cargo.lock" and not path.startswith("bindings/")
    }
    assert side, "no side lock found outside bindings/ - the filter is wrong"
    assert {d for d, _ in _pr().SIDE_WORKSPACES} == side


def test_side_workspace_dry_run_names_the_manifest(capsys):
    mod = _pr()
    for manifest_dir, fatal_offline in mod.SIDE_WORKSPACES:
        assert mod.refresh_side_lock(manifest_dir, False, fatal_offline) == 0
        out = capsys.readouterr().out
        assert "would run: cargo metadata" in out
        assert f"--manifest-path {manifest_dir}/Cargo.toml" in out
        assert f"refreshes {manifest_dir}/Cargo.lock" in out


def _write(path, text):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text)


def _side_workspace(root, name, member_dep):
    _write(
        root / name / "Cargo.toml",
        f'[package]\nname = "{name.rsplit("/", 1)[-1]}"\nversion = "0.0.0"\nedition = "2021"\n\n'
        f'[workspace]\n\n[dependencies]\n{member_dep} = {{ path = "{"../" * (name.count("/") + 1)}{member_dep}" }}\n',
    )
    _write(root / name / "src" / "main.rs", "fn main() {}\n")


def test_bump_refreshes_the_sweep_lock_even_when_another_side_lock_fails(monkeypatch, tmp_path):
    """Issue #2892: the 2026-11-17 prep left tools/differential-sweep/Cargo.lock naming
    the old versions because demo/'s lock had drifted, its guarded refresh failed, and
    that aborted the loop before the sweep lock was touched."""
    root = tmp_path
    _write(root / "Cargo.toml", '[workspace]\nmembers = ["alpha"]\nresolver = "2"\n')
    _write(root / "alpha" / "Cargo.toml", '[package]\nname = "alpha"\nversion = "1.0.0"\nedition = "2021"\n')
    _write(root / "alpha" / "src" / "lib.rs", "")
    _side_workspace(root, "demo", "alpha")
    _side_workspace(root, "tools/differential-sweep", "alpha")
    for d in (".", "demo", "tools/differential-sweep"):
        subprocess.run(
            ["cargo", "metadata", "--offline", "--format-version", "1"],
            cwd=root / d, capture_output=True, check=True,
        )
    demo_lock = root / "demo" / "Cargo.lock"
    demo_lock.write_text(demo_lock.read_text() + '\n[[package]]\nname = "stale-only-in-demo"\nversion = "0.1.0"\nsource = "registry+https://github.com/rust-lang/crates.io-index"\n'
        'checksum = "0000000000000000000000000000000000000000000000000000000000000000"\n')

    mod = _pr()
    monkeypatch.setattr(mod, "ROOT", root)
    mod.bump_version("alpha", "1.1.0", True)
    assert mod.refresh_lock(True) == 0
    assert mod.refresh_side_locks(True) == 1

    sweep = (root / "tools" / "differential-sweep" / "Cargo.lock").read_text()
    assert re.search(r'name = "alpha"\nversion = "1.1.0"', sweep), sweep
    assert "stale-only-in-demo" in demo_lock.read_text()


def _glob(path):
    doc = yaml.safe_load(path.read_text())
    on = doc.get("on", doc.get(True))
    (g,) = on["push"]["tags"]
    return g


def _all_pairs():
    return [tuple(t.split("=", 1)) for t in PAIRS_FILE.read_text().split()]


def _pairs():
    return [(c, v) for c, v in _all_pairs() if c not in ABSORBED]


def _planned():
    """Crates in any wave plan or follow-up patch plan (`docs/release-plan-*.pairs`)."""
    out = set()
    for f in sorted((REPO / "docs").glob("release-plan-*.pairs")):
        out |= {t.split("=", 1)[0] for t in f.read_text().split()}
    return out


def test_lane_set_is_not_vacuous():
    assert len(LANES) == 65, [p.name for p in LANES]


REUSABLE = WF / "publish-crate.yml"
REUSABLE_USES = "./.github/workflows/publish-crate.yml"


def _reusable():
    doc = yaml.safe_load(REUSABLE.read_text())
    on = doc.get("on", doc.get(True))
    return doc, on["workflow_call"]["inputs"]


@pytest.mark.parametrize("path", LANES, ids=lambda p: p.name)
def test_lane_glob_and_caller_inputs_name_the_same_crate(path):
    """The tag glob `<crate>-v*` and `with.crate` must agree and name a real crate:
    a lane copy-pasted from a sibling and only half-renamed publishes the WRONG
    crate (or gates the wrong note)."""
    glob = _glob(path)
    assert glob.endswith("-v*"), f"{path.name}: tag glob {glob!r} is not <crate>-v*"
    crate = glob[: -len("-v*")]
    assert _crate_dir(crate).is_dir(), f"{path.name}: no crate dir {crate}/"
    assert re.search(rf'^name\s*=\s*"{re.escape(crate)}"', (_crate_dir(crate) / "Cargo.toml").read_text(), re.M)
    doc = yaml.safe_load(path.read_text())
    assert list(doc["jobs"]) == ["publish"], f"{path.name}: a caller has exactly one job"
    job = doc["jobs"]["publish"]
    assert set(job) == {"permissions", "uses", "secrets", "with"}, f"{path.name}: unexpected job keys {sorted(job)}"
    assert job["uses"] == REUSABLE_USES, f"{path.name}: does not call the reusable lane"
    assert job["secrets"] == "inherit"
    assert job["permissions"] == {"contents": "write"}
    assert job["with"]["crate"] == crate, f"{path.name}: with.crate {job['with']['crate']!r}, glob says {crate}"
    _, inputs = _reusable()
    assert set(job["with"]) <= set(inputs), f"{path.name}: unknown inputs {sorted(set(job['with']) - set(inputs))}"
    assert "cargo " not in path.read_text().replace("`cargo publish`", ""), f"{path.name}: a caller must not carry its own cargo steps"


def test_reusable_lane_publishes_only_its_input_crate_behind_the_gate():
    doc, inputs = _reusable()
    assert inputs["crate"]["required"] is True
    assert inputs["build-gate"]["default"] == "bare-metal"
    job = doc["jobs"]["publish"]
    assert job["environment"] == "crates-io", "publish is not behind the crates-io environment"
    assert job["permissions"] == {"contents": "write"}
    text = REUSABLE.read_text()
    published = re.findall(r"cargo publish -p (\S+)", text)
    assert published == ['"$CRATE"'], published
    for pkg in re.findall(r"cargo (?:\+nightly )?(?:test|clippy|build) -p (\S+)", text):
        assert pkg == '"$CRATE"', f"gate runs against {pkg}, not $CRATE"
    for step in job["steps"]:
        if "cargo " in str(step.get("run", "")) and "fuzz" not in step["name"]:
            assert step["env"]["CRATE"] == "${{ inputs.crate }}", step["name"]
    assert 'GITHUB_REF_NAME#"$CRATE"-v' in text, "version is not derived from the <crate>-v prefix"
    assert "docs/release-notes/$CRATE-" in text, "release-note path does not name the crate"
    assert "tags" not in doc.get("on", doc.get(True)), "the reusable lane must not trigger on tags itself"
    names = [s["name"] for s in job["steps"] if "name" in s]
    assert names.index("Gate — tag matches crate version") < names.index("Publish")
    assert names.index("Gate — release note exists for this version") < names.index("Publish")
    assert names.index("Gate — tests") < names.index("Publish")


@pytest.mark.parametrize("gate,expected", [
    ("bare-metal", "--no-default-features --target thumbv7em-none-eabi"),
    ("no-default", "--no-default-features --locked"),
    ("default", 'cargo build -p "$CRATE" --locked'),
])
def test_reusable_build_gate_values_each_select_one_step(gate, expected):
    doc, _ = _reusable()
    selected = [s for s in doc["jobs"]["publish"]["steps"] if f"inputs.build-gate == '{gate}'" in str(s.get("if", ""))]
    assert len(selected) == 1 and expected in selected[0]["run"]


def test_tombstone_pair_plan_gives_each_absorbed_crate_one_lane():
    """Absorbed crates had their lanes removed in 2026-10; the final tombstone wave
    restores one lane per crate and pins its manifest, note and code-free shape."""
    pairs = dict(t.split("=", 1) for t in TOMBSTONE_PAIRS_FILE.read_text().split())
    assert pairs == {
        "mp4-emsg": "0.10.0",
        "rtcp-packet": "0.7.0",
        "tshttp-runtime": "0.3.0",
    }
    lane_crates = {_glob(p)[: -len("-v*")] for p in LANES}
    for crate, version in pairs.items():
        assert crate in ABSORBED and crate in lane_crates
        manifest = _crate_dir(crate) / "Cargo.toml"
        assert re.search(rf'^version\s*=\s*"{re.escape(version)}"', manifest.read_text(), re.M)
        assert '[dependencies]' not in manifest.read_text()
        assert (REPO / "docs" / "release-notes" / f"{crate}-{version}.md").is_file()
        assert f'[package]\nname = "{crate}"' in manifest.read_text()


def test_every_plan_crate_has_exactly_one_lane_and_the_lockstep_has_none_of_its_own():
    lane_crates = {_glob(p)[: -len("-v*")] for p in LANES}
    planned = _planned()
    assert set(ABSORBED.values()) - UNLANED_ABSORBERS <= lane_crates, "an absorbing crate must keep its own lane"
    assert planned - set(LOCKSTEP) <= lane_crates, f"no lane for: {sorted(planned - set(LOCKSTEP) - lane_crates)}"
    assert not (lane_crates & set(LOCKSTEP)), "a lockstep crate has its own lane: it would publish twice"
    assert lane_crates - planned == UNRELEASED, f"unplanned lanes: {sorted(lane_crates - planned - UNRELEASED)}"
    assert set(LOCKSTEP) <= planned
    assert not (planned & UNRELEASED), "an unreleased crate must not be in the pair list"


def test_every_planned_tag_matches_exactly_one_lane_glob():
    """`dvb-ci-v*` must not also catch `dvb-ci-runtime-v...`, and `v*` must not
    catch a crate tag: two matching lanes would race to publish one version."""
    pairs = [f"{c}={v}" for c, v in _pairs()]
    tags = subprocess.run(
        [sys.executable, str(REPO / "tools" / "prepare-release.py"), "--tag-order", *pairs],
        capture_output=True, text=True, check=True,
    ).stdout.split()
    globs = [_glob(p) for p in LANES] + [_glob(WF / "release.yml")]
    assert len(tags) == 48
    for t in tags:
        hits = [g for g in globs if fnmatch.fnmatchcase(t, g)]
        assert len(hits) == 1, f"tag {t} matches {hits}"


def test_lockstep_release_yml_publishes_in_dependency_order():
    text = (WF / "release.yml").read_text()
    order = re.findall(r"^\s*publish_crate ([\w-]+)\s*$", text, re.M)
    assert sorted(order) == sorted(LOCKSTEP), order
    pr = _pr()
    for i, crate in enumerate(order):
        deps = {d for d in pr._publish_deps(pr.crate_manifest(crate)) if d in LOCKSTEP and d != crate}
        later = deps - set(order[:i])
        assert not later, f"release.yml publishes {crate} before its lockstep dependency {sorted(later)}"
    gate = re.search(r"for c in ([\w\- ]+); do", text).group(1).split()
    assert sorted(gate) == sorted(LOCKSTEP), "the tag==version gate does not cover all five crates"


def test_lockstep_test_gate_has_a_timeout_and_matches_ci_flags():
    """The lockstep gate runs after ~33 crates are live: it must not hang forever."""
    doc = yaml.safe_load((WF / "release.yml").read_text())
    steps = {s.get("name"): s for s in doc["jobs"]["publish"]["steps"]}
    gate = steps["Gate — full test suite"]
    assert gate.get("timeout-minutes"), "no timeout on the lockstep test gate"
    assert "--locked" in gate["run"] and "--all-features" in gate["run"]


def test_yank_workflow_has_no_stale_default_crate_list():
    """yank.yml once defaulted `crates` to `dvb-common,dvb-si,...` (a crate that no longer
    exists, omitting every other): a bare `-f version=X` yanked the wrong set."""
    doc = yaml.safe_load((WF / "yank.yml").read_text())
    inputs = doc.get("on", doc.get(True))["workflow_dispatch"]["inputs"]
    assert inputs["crates"].get("required") is True and "default" not in inputs["crates"]
    assert "dvb-common" not in str(inputs)


def test_package_check_workflow_is_manual_only_and_runs_the_package_step():
    doc = yaml.safe_load((WF / "package-check.yml").read_text())
    on = doc.get("on", doc.get(True))
    assert list(on) == ["workflow_dispatch"], "package-check must stay manual (it is slow)"
    run = "\n".join(s.get("run", "") for s in doc["jobs"]["package-check"]["steps"])
    assert "tools/finalize-release-check.py" in run and "--package" in run
    assert "CARGO_REGISTRY_TOKEN" not in (WF / "package-check.yml").read_text(), "the package check must hold no publish secret"


def test_plan_section_6_is_the_generated_tag_order():
    pr = _pr()
    pairs = [f"{c}={v}" for c, v in _pairs()]
    order = subprocess.run(
        [sys.executable, str(REPO / "tools" / "prepare-release.py"), "--tag-order", *pairs],
        capture_output=True, text=True, check=True,
    ).stdout.split()
    doc = (REPO / "docs" / "history" / "release-plan-2026-10.md").read_text()
    sec = doc[doc.index("## 6. Topological tag order") : doc.index("## 7. Release lanes")]
    listed = re.findall(r"^(\d+)\. `([^`]+)`", sec, re.M)
    absorbed_tags = {f"{c}-v{v}" for c, v in _all_pairs() if c in ABSORBED}
    assert [t for _, t in listed if t not in absorbed_tags] == order, "plan section 6 drifted from `prepare-release.py --tag-order`"
    assert [int(n) for n, _ in listed] == list(range(1, len(listed) + 1))
    del pr


@pytest.mark.parametrize(
    "needle",
    [
        "git tag --points-at",  # not `git tag -l | wc -l`, which counts every tag in the repo
        "git ls-remote --tags origin",
        "|| { echo \"FAILED to create $t\"; break; }",  # the tag-creation loop checks its exit status
        "tools/check-release-env.py",
        "## 8. Failure playbook",
        "**(a) A lane gate failed",
        "**(b) A partial wave",
        "**(c) A partial lockstep",
        "12.0.1",
        "**(d) Yank vs patch-republish.**",
        "**(e) Rate limits and the three-tag rule.**",
        "Published-dependency consistency",
        "attach-binaries.yml -f tag=multimux-cli-v0.11.0",
        "zenith-tv",
        "axis-origin",
        "migration-notes-downstream.md",
        "--package",
        "--allow-tag-commit",
    ],
)
def test_runbook_carries_the_round_3_procedures(needle):
    assert needle in (REPO / "docs" / "history" / "RELEASE-RUNBOOK-2026-10.md").read_text()


def test_runbook_no_longer_counts_every_tag_in_the_repo():
    assert "git tag -l | wc -l" not in (REPO / "docs" / "history" / "RELEASE-RUNBOOK-2026-10.md").read_text()


def test_runbook_does_not_misplace_the_lockstep_slot():
    """The runbook once said v12.0.0 comes 'right after mpeg-ts'; the script's order
    puts it later. The doc may only say what the script does."""
    order = subprocess.run(
        [sys.executable, str(REPO / "tools" / "prepare-release.py"), "--tag-order", *[f"{c}={v}" for c, v in _pairs()]],
        capture_output=True, text=True, check=True,
    ).stdout.split()
    assert order.index("v12.0.0") > order.index("mpeg-ts-v0.6.0") + 1  # the premise of the old claim is false
    runbook = (REPO / "docs" / "history" / "RELEASE-RUNBOOK-2026-10.md").read_text()
    assert "right after `mpeg-ts-v0.6.0`" not in runbook
    doc = (REPO / "docs" / "history" / "release-plan-2026-10.md").read_text()
    sec = doc[doc.index("## 6. Topological tag order") : doc.index("## 7. Release lanes")]
    recorded = [t for _, t in re.findall(r"^(\d+)\. `([^`]+)`", sec, re.M)]
    assert f"position {recorded.index('v12.0.0') + 1}" in runbook
