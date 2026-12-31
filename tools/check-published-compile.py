#!/usr/bin/env python3
"""Does the newest published version of every crate still compile once this tree ships?

For each crate X: download X's newest crates.io version, make it the only member of
a scratch workspace, and `[patch.crates-io]` every *other* workspace crate that
steps to a semver-compatible new version (the tree's code replaces the published
one for anything X depends on), then `cargo check --all-features -p X`. A crate
that steps to a new caret epoch is not patched: published consumers keep the old
epoch from crates.io, as they would in the field. Prints which version of each
of our crates every check used ("tree" = path from this tree).

    tools/check-published-compile.py --scratch DIR [--pairs FILE] [--crate X ...]
                                     [--patch a,b] [--tree DIR]

--pairs   `name=version` lines, the versions about to ship (default: the manifests)
--crate   check only these, comma-separated or repeated (any crates.io name, e.g. multimux-cli)
--patch   patch only these crates and what they depend on in this tree: a partly updated world
Run by hand before a release; nothing is published or committed.
"""

import argparse, importlib, json, os, shutil, subprocess, sys, tarfile, tomllib, urllib.request
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent))
crates_io = importlib.import_module("crates-io")


def epoch(version):
    major, minor, patch = (int(p) for p in version.split("-")[0].split("."))
    return (major,) if major else (0, minor) if minor else (0, 0, patch)


def workspace_crates(tree):
    root = tomllib.loads((tree / "Cargo.toml").read_text())["workspace"]["members"]
    found = {}
    for member in root:
        package = tomllib.loads((tree / member / "Cargo.toml").read_text())["package"]
        if package.get("publish", True) is not False:
            found[package["name"]] = (tree / member, package["version"])
    return found


def download(name, version, dest):
    url = f"https://static.crates.io/crates/{name}/{name}-{version}.crate"
    request = urllib.request.Request(url, headers={"User-Agent": crates_io.USER_AGENT})
    with urllib.request.urlopen(request, timeout=60) as response:
        tarfile.open(fileobj=response, mode="r|gz").extractall(dest, filter="data")
    return dest / f"{name}-{version}"


def used_versions(probe, env, ours, subject):
    out = subprocess.run(["cargo", "tree", "-p", subject, "--all-features", "-e", "normal,build", "--prefix", "none",
                          "--format", "{p}"], cwd=probe, capture_output=True, text=True, env=env).stdout
    seen = {tuple(line.split()[:2]) + ((" tree",) if "(/" in line else ("",)) for line in out.splitlines()}
    return " ".join(f"{n} {v[1:]}{t}" for n, v, t in sorted(seen) if n in ours and n != subject)


def closure(roots, ours):
    todo, seen = list(roots), set()
    while todo:
        name = todo.pop()
        if name in seen or name not in ours:
            continue
        seen.add(name)
        manifest = tomllib.loads((ours[name][0] / "Cargo.toml").read_text())
        tables = [manifest.get("dependencies", {}), manifest.get("build-dependencies", {})]
        tables += [t.get(k, {}) for t in manifest.get("target", {}).values() for k in ("dependencies", "build-dependencies")]
        todo += [dep for table in tables for dep in table]
    return seen


def main():
    arg = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    arg.add_argument("--scratch", required=True, type=Path)
    arg.add_argument("--tree", type=Path, default=Path(__file__).resolve().parent.parent)
    arg.add_argument("--pairs", type=Path)
    arg.add_argument("--crate", action="append", default=[])
    arg.add_argument("--patch")
    args = arg.parse_args()
    args.crate = [c for item in args.crate for c in item.split(",")]
    tree, scratch = args.tree.resolve(), args.scratch.resolve()
    ours = workspace_crates(tree)
    shipping = {n: v for n, (_, v) in ours.items()}
    if args.pairs:
        shipping.update(line.strip().split("=") for line in args.pairs.read_text().split() if "=" in line)
    live = {n: crates_io.live_version(n) for n in sorted(set(ours) | set(args.crate))}
    only = closure(args.patch.split(","), ours) if args.patch else None
    env = {**os.environ, "CARGO_TARGET_DIR": str(scratch / "target"),
           "CARGO_RESOLVER_INCOMPATIBLE_RUST_VERSIONS": "fallback"}
    failed = []
    for name in args.crate or [n for n in live if live[n] and n in ours]:
        probe = scratch / "probe" / name
        shutil.rmtree(probe, ignore_errors=True)
        probe.mkdir(parents=True)
        src = download(name, live[name], probe)
        src.rename(probe / name)
        patches = [f'{n} = {{ path = "{ours[n][0]}" }}' for n in sorted(ours)
                   if n != name and live[n] and (only is None or n in only)
                   and shipping[n] != live[n] and epoch(shipping[n]) == epoch(live[n])]
        (probe / "Cargo.toml").write_text(f'[workspace]\nmembers = ["{name}"]\nresolver = "2"\n\n[patch.crates-io]\n' + "\n".join(patches) + "\n")
        shutil.copy(tree / "Cargo.lock", probe / "Cargo.lock")
        run = subprocess.run(["cargo", "check", "--all-features", "-p", name], cwd=probe, env=env, capture_output=True, text=True)
        verdict = "ok" if run.returncode == 0 else "FAIL"
        print(f"{verdict:4} {name} {live[name]} | patched {len(patches)} | {used_versions(probe, env, set(ours), name)}", flush=True)
        if run.returncode:
            failed.append(name)
            print("\n".join(l for l in run.stderr.splitlines() if l.startswith("error"))[:1500])
    print("failed:", " ".join(failed) or "none")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
