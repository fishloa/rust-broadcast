import importlib.util
import pathlib

SPEC = importlib.util.spec_from_file_location(
    "semver_plan", pathlib.Path(__file__).parents[1] / "semver_plan.py"
)
semver_plan = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(semver_plan)

ROOT = "/w"


def package(name, deps=(), publish=None, version="0.1.0"):
    return {
        "name": name,
        "id": name,
        "version": version,
        "publish": publish,
        "manifest_path": f"{ROOT}/{name}/Cargo.toml",
        "dependencies": [{"name": d, "kind": k} for d, k in deps],
    }


METADATA = {
    "workspace_root": ROOT,
    "workspace_members": ["core", "wire", "app", "helper"],
    "packages": [
        package("core"),
        package("wire", deps=[("core", None)]),
        package("app", deps=[("wire", None)]),
        package("helper", publish=[], deps=[("core", None)]),
        package("outside"),
    ],
}


def names(packages):
    return [p["name"] for p in packages]


def test_only_publishable_workspace_members_are_planned():
    assert names(semver_plan.publishable(METADATA)) == ["app", "core", "wire"]


def test_a_changed_source_pulls_in_its_transitive_dependents():
    assert names(semver_plan.affected(METADATA, ["core/src/lib.rs"])) == ["app", "core", "wire"]
    assert names(semver_plan.affected(METADATA, ["app/src/lib.rs"])) == ["app"]


def test_manifest_counts_and_tests_docs_and_lockfile_do_not():
    assert names(semver_plan.affected(METADATA, ["wire/Cargo.toml"])) == ["app", "wire"]
    assert semver_plan.affected(METADATA, ["wire/tests/it/a.rs", "wire/README.md", "Cargo.lock"]) == []


def test_a_dev_dependency_does_not_propagate():
    md = {**METADATA, "packages": [*METADATA["packages"][:1], package("wire", deps=[("core", "dev")])]}
    md["workspace_members"] = ["core", "wire"]
    assert names(semver_plan.affected(md, ["core/src/lib.rs"])) == ["core"]


def test_required_bump_is_read_from_the_summary_line():
    assert semver_plan.required_bump("x\n     Summary semver requires new major version: 6 major\n") == "major"
    assert semver_plan.required_bump("     Summary semver requires new minor version: 1 minor") == "minor"
    assert semver_plan.required_bump("     Summary no semver update required\n") == "none"
    assert semver_plan.required_bump("error: could not compile") == "unknown"
