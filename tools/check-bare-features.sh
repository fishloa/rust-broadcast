#!/usr/bin/env bash
# Per-crate bare-feature compile gate: every workspace member's tests must
# compile with `--no-default-features`, one invocation per crate so workspace
# feature unification cannot re-enable what a crate alone would not have
# (rtmp-runtime's secret_hygiene.rs failed this and the unified lane hid it).
# A crate with a `std` feature is checked with `--features std`. A crate whose
# lib.rs declares `no_std` is ALSO checked with no features at all, so its test
# modules must compile against `alloc` alone (or be gated on `std`).
#
# Every optional feature of the crates in `each_feature_alone` is then built by
# itself: `--all-features` unifies them, so an import or an item left behind by
# ONE feature being off is invisible to every other lane (multimux built
# `--features whip` with an unused `RouteConfig` import, #4083). A feature that
# genuinely needs another declares it in [features] rather than being skipped
# here (a feature that implies another declares that in [features]).
#
# Usage: tools/check-bare-features.sh [--shard I/N] [--dry-run] [crate...]
#   (default: every member, all in this one invocation)
#
# The work is a fixed, ordered list of units: one per crate (its lib, tests and
# no-std checks, kept together so the crate's own build is not repeated across
# shards) and one per (crate, feature) of `each_feature_alone`. `--shard I/N`
# runs the units whose position modulo N is I, so N shards with I = 0..N-1 run
# every unit exactly once; CI splits the lane this way. `--dry-run` prints each
# unit's cargo commands prefixed with its shard instead of running them.
set -uo pipefail
cd "$(dirname "$0")/.." || exit 1

shard_index=0
shard_count=1
dry_run=0
while [ "$#" -gt 0 ]; do
    case "$1" in
        --shard)
            [[ "${2:-}" =~ ^([0-9]+)/([1-9][0-9]*)$ ]] || { echo "--shard needs I/N" >&2; exit 2; }
            shard_index=${BASH_REMATCH[1]}
            shard_count=${BASH_REMATCH[2]}
            [ "$shard_index" -lt "$shard_count" ] || { echo "--shard I/N needs I < N" >&2; exit 2; }
            shift 2
            ;;
        --dry-run)
            dry_run=1
            shift
            ;;
        *) break ;;
    esac
done

unit=-1
mine() {
    unit=$((unit + 1))
    [ $((unit % shard_count)) -eq "$shard_index" ]
}

run() {
    if [ "$dry_run" = 1 ]; then
        echo "unit $unit: $*"
    else
        "$@"
    fi
}

each_feature_alone=(broadcast-bitstream broadcast-client multimux rtsp-runtime transmux)

# A binary-only member (dvb-tools, multimux-cli) has no library to check, and
# its `default` features are the ones it ships with; it is skipped rather than
# given a `--lib` invocation cargo rejects.
members=$(cargo metadata --no-deps --format-version 1 --locked | python3 -c '
import json, os, sys
meta = json.load(sys.stdin)
ids = set(meta["workspace_members"])
for p in sorted(meta["packages"], key=lambda p: p["name"]):
    if p["id"] in ids:
        lib = os.path.join(os.path.dirname(p["manifest_path"]), "src", "lib.rs")
        has_lib = any(
            set(t["kind"]) & {"lib", "rlib", "cdylib", "proc-macro"} for t in p["targets"]
        )
        if not has_lib:
            continue
        try:
            nostd = "no_std" in open(lib).read()
        except OSError:
            nostd = False
        has_examples = any("example" in t["kind"] for t in p["targets"])
        print(p["name"], "std" if "std" in p["features"] else "-", "nostd" if nostd else "-", "examples" if has_examples else "-")
')

fail=0
while read -r c has_std is_nostd has_examples; do
    if [ "$#" -gt 0 ]; then
        case " $* " in *" $c "*) ;; *) continue ;; esac
    fi
    mine || continue
    # `cargo check` with no `--tests` builds the crate's examples and benches
    # too, and an example is rarely `no_std` (multimux's serve a tokio server):
    # gating it would fail every http crate for a reason that has nothing to do
    # with its features. `--lib` keeps the crate alone; `--tests` keeps the
    # test modules, which are the thing this gate exists for.
    if [ "$has_std" = "std" ]; then
        echo "::group::$c (--no-default-features --features std, lib)"
        run cargo check -p "$c" --lib --no-default-features --features std --locked || { echo "::error::$c fails bare"; fail=1; }
        echo "::endgroup::"
        echo "::group::$c (--no-default-features --features std, tests)"
        run cargo check -p "$c" --tests --no-default-features --features std --locked || { echo "::error::$c test modules fail bare"; fail=1; }
        echo "::endgroup::"
    else
        echo "::group::$c (--no-default-features, lib)"
        run cargo check -p "$c" --lib --no-default-features --locked || { echo "::error::$c fails bare"; fail=1; }
        echo "::endgroup::"
        echo "::group::$c (--no-default-features, tests)"
        run cargo check -p "$c" --tests --no-default-features --locked || { echo "::error::$c test modules fail bare"; fail=1; }
        echo "::endgroup::"
    fi
    # An example that needs `std` or another feature declares it with
    # `required-features`; one that does not fails here (rtp-packet's
    # `parse_packet`, #5166). Plain `--no-default-features`, as
    # `cargo test -p <crate> --no-default-features` builds it.
    if [ "$has_examples" = "examples" ]; then
        echo "::group::$c (--no-default-features, examples)"
        run cargo check -p "$c" --examples --no-default-features --locked || { echo "::error::$c examples fail bare"; fail=1; }
        echo "::endgroup::"
    fi
    if [ "$is_nostd" = "nostd" ] && [ "$has_std" = "std" ]; then
        echo "::group::$c (--no-default-features, no std)"
        run cargo check -p "$c" --lib --no-default-features --locked || { echo "::error::$c fails bare without std"; fail=1; }
        run cargo check -p "$c" --tests --no-default-features --locked || { echo "::error::$c test modules fail bare without std"; fail=1; }
        echo "::endgroup::"
    fi
done <<< "$members"

# Every non-`default` feature of one crate, built by itself, without `std` and
# (when the crate has one) with it. The feature list comes from the manifest via
# cargo metadata so a new feature is covered without editing this script.
#
# The library is checked in an invocation of its own. In one `--lib --tests`
# invocation cargo builds the library with the features the dev-dependencies ask
# for: broadcast-bitstream's test-harness pulls in transmux, which turns `h264`
# back on, so `hevc` was never compiled alone (#5145, and #4873 before it).
check_each_feature_alone() {
    local c=$1 f set
    local feats=() sets
    while IFS= read -r f; do
        feats+=("$f")
    done < <(cargo metadata --no-deps --format-version 1 --locked | python3 -c '
import json, sys
for p in json.load(sys.stdin)["packages"]:
    if p["name"] == sys.argv[1]:
        print("\n".join(sorted(f for f in p["features"] if f != "default")))
' "$c")
    if [ "${#feats[@]}" -eq 0 ]; then
        echo "::error::$c: no feature list read"
        fail=1
        return
    fi
    for f in "${feats[@]}"; do
        mine || continue
        sets=("$f")
        if [ "$f" != std ] && [[ " ${feats[*]} " == *" std "* ]]; then
            sets+=("std,$f")
        fi
        for set in "${sets[@]}"; do
            echo "::group::$c (--no-default-features --features $set)"
            run cargo check -p "$c" --lib --no-default-features --features "$set" --locked \
                || { echo "::error::$c lib fails with only '$set'"; fail=1; }
            run cargo check -p "$c" --tests --no-default-features --features "$set" --locked \
                || { echo "::error::$c test modules fail with only '$set'"; fail=1; }
            echo "::endgroup::"
        done
    done
}

# The no-aac audio combinations that a dev-dependency used to rescue (#4873).
check_bitstream_no_aac_audio() {
    local c=broadcast-bitstream f
    for f in ac3,dts,mpeg-audio dts,mpeg-audio; do
        mine || continue
        echo "::group::$c (--lib --no-default-features --features $f)"
        run cargo check -p "$c" --lib --no-default-features --features "$f" --locked \
            || { echo "::error::$c lib fails with '$f'"; fail=1; }
        echo "::endgroup::"
    done
}

for c in "${each_feature_alone[@]}"; do
    if [ "$#" -gt 0 ]; then
        case " $* " in *" $c "*) ;; *) continue ;; esac
    fi
    check_each_feature_alone "$c"
done
check_bitstream_no_aac_audio "$@"
exit "$fail"
