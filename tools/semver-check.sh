#!/usr/bin/env bash
# Public-API semver check of the publishable workspace crates against their
# latest published release, with `cargo-semver-checks` (CI pins 0.51.0).
#
#   tools/semver-check.sh [crate...]                every publishable crate, or the named ones
#   tools/semver-check.sh --changed-from <sha>      the crates changed since <sha> and their dependents
#
# Baseline: the latest version on crates.io, looked up with tools/crates-io.py
# (the only permitted way to query it). A crate that is not published yet is
# skipped with a notice.
#
# Verdict: cargo-semver-checks compares the baseline with the manifest version
# and judges the API change against the bump the manifest already makes. For a
# 0.x crate a minor bump (0.10 -> 0.11) is a major-class bump; at 1.x or above
# only a new major version permits a breaking change. An unchanged version
# (manifest == baseline) is checked as a patch release, so every breaking change
# is reported. `required` is the bump the API change needs (major, minor, none).
#
# Exit 1 when any crate's API change outruns its manifest bump.
set -uo pipefail
cd "$(dirname "$0")/.." || exit 1

changed_from=""
if [ "${1:-}" = "--changed-from" ]; then
    changed_from="${2:?--changed-from needs a commit}"
    shift 2
fi

if [ "$#" -gt 0 ]; then
    plan=$(python3 tools/semver_plan.py plan | awk -v want=" $* " 'index(want, " " $1 " ") { print }') || exit 2
elif [ -n "$changed_from" ]; then
    plan=$(git diff --name-only "$changed_from" HEAD | python3 tools/semver_plan.py plan --changed-from-stdin) || exit 2
else
    plan=$(python3 tools/semver_plan.py plan) || exit 2
fi

logs="${CARGO_TARGET_DIR:-target}/semver-checks"
mkdir -p "$logs"
rows=""
failed=0
errored=0

row() { rows+=$(printf '%-24s %-10s %-10s %-9s %s' "$1" "$2" "$3" "$4" "$5")$'\n'; }

while read -r crate manifest; do
    [ -n "$crate" ] || continue
    live=$(python3 tools/crates-io.py version "$crate") || { row "$crate" "?" "$manifest" "?" "lookup failed"; errored=1; continue; }
    baseline=${live#"$crate "}
    if [ "$baseline" = "ABSENT" ]; then
        row "$crate" "-" "$manifest" "-" "skipped: not published"
        continue
    fi
    if [ "$(printf '%s\n%s\n' "$baseline" "$manifest" | sort -V | head -n1)" != "$baseline" ]; then
        row "$crate" "$baseline" "$manifest" "-" "skipped: manifest behind crates.io"
        continue
    fi
    log="$logs/$crate.log"
    cargo semver-checks -p "$crate" --baseline-version "$baseline" >"$log" 2>&1
    rc=$?
    required=$(python3 tools/semver_plan.py summary <"$log")
    if [ "$rc" -eq 0 ]; then
        row "$crate" "$baseline" "$manifest" "$required" "ok"
    elif grep -q 'no crates with library targets selected' "$log"; then
        # A binary-only crate has no API surface, and cargo-semver-checks says
        # so with a non-zero exit. That is not a breaking change (#5098).
        row "$crate" "$baseline" "$manifest" "-" "skipped: no library target"
    else
        failed=1
        row "$crate" "$baseline" "$manifest" "$required" "BREAKING (log: $log)"
    fi
done <<<"$plan"

table=$(printf '%-24s %-10s %-10s %-9s %s\n' crate baseline manifest required verdict; printf '%s' "$rows")
echo "$table"
if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then
    { echo '```'; echo "$table"; echo '```'; } >>"$GITHUB_STEP_SUMMARY"
fi
[ "$errored" -eq 0 ] || exit 2
exit "$failed"
