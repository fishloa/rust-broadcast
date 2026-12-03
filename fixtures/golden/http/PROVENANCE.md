# PROVENANCE


## Broadcast-auth goldens

# broadcast-auth wire goldens

Generated from unmodified `main` at commit 182d03f78bd508981c2f2dace5efeebcfe8823d6 (the W1-T baseline).

Bless command (writes instead of comparing):

    GOLDEN_BLESS=$PWD/fixtures/golden/http cargo test -p broadcast-auth --locked --test golden_wire

Never regenerate on this branch. A deliberate difference is edited into the file in the commit that causes it and
listed in CHANGELOG `[Unreleased]`.

## Independent oracle

`http-auth` (the third-party crate this crate's challenge parser and client are built on) parses
every rendered challenge back in `broadcast-auth/tests/it/challenge_render.rs`, so a golden that
records a challenge `http-auth` cannot read fails even before the comparison. `respond`'s
`Authorization` header is cross-checked against the header `http-auth`'s own client builds for the
same credentials (`digest_params.rs`).

`GOLDEN_BLESS` refuses to write when `CI` is set, so a re-bless cannot ride along in a CI run.



## Media-doctor goldens

# watch goldens

Taken from `main` at commit `182d03f78bd508981c2f2dace5efeebcfe8823d6`, before the
de-hand-roll W1-P metrics rewrite.

- `m6-single.prom` — `WatchState::render_prometheus()` for `fixtures/ts/m6-single.ts`
  (7-packet datagrams, 1 ms synthetic clock step).
- `http-response-head.txt` — status line + headers the old `media-doctor watch` bin
  sends for `GET /metrics`.

The old renderer no longer exists on this branch, so these goldens cannot be
regenerated here. To regenerate one, check out the commit above (or any commit
that still has `WatchState::render_prometheus`) in a scratch worktree and dump
`render_prometheus()` for the same fixture, chunked into 7-packet datagrams
with a 1 ms synthetic clock step. `h264-aac.prom` is the same dump for
`fixtures/ts/h264-aac.ts` (H.264 + AAC PIDs: per-PID `pid="0x0100"` series and
two conformance indicators).

## Live comparators

- `m6-single.prom` and `h264-aac.prom` are compared, semantically (HELP/TYPE per family, every
  series and value), by
  `src/watch_metrics.rs::tests::{real_fixture,per_pid}_exposition_equals_the_main_golden_semantically`.
- `http-response-head.txt` is compared semantically (status line; headers
  lower-cased with `date` and `content-length` removed; `content-length` equals
  the body) by
  `src/metrics_server.rs::tests::response_head_matches_the_main_golden_after_normalisation`.

## Text differences between the old renderer and the exporter

All semantically neutral for a Prometheus scraper; checked on `m6-single` with
`diff <(sort old) <(sort new)`:

1. The `# clauses: Continuity_count_error=TR 101 290 v1.4.1 Table 5.0a indicator 1.4`
   comment line is gone (the clause is now only on `ConformanceSample::clause`).
   This is lost operator-visible information, accepted by the owner.
2. A family with no series yet no longer writes bare `# HELP`/`# TYPE` lines
   (the exporter writes headers only together with a sample). On `m6-single`
   this drops the headers of `media_doctor_codec_signalling_mismatch` and
   `media_doctor_pts_dts_anomaly`, which have no per-PID series for that
   capture. (The plan expected HELP/TYPE to be identical; that cannot hold for
   header-only families, so the comparators drop the old side's header-only
   families before comparing.)
3. Families are separated by a blank line and are in a different order.
4. Every HELP text, TYPE and sample value is otherwise identical.



## Multimux goldens

# Golden outputs

Byte-for-byte expected outputs of `render_manifest` (`multimux/src/output/smooth.rs`),
generated from the **pre-quick-xml code on `origin/main` commit `b383d298`**
(`refactor!: consolidate duplicated implementations (#1141)`), not from the quick-xml branch:
`smooth-video-audio.xml` (a video + audio window) and `smooth-empty.xml` (an empty window).

`render_manifest` is private, so the test is a unit test. To regenerate, build **main's own
`smooth.rs`** and add ONLY the test function to it (never copy the branch's `smooth.rs`
over main's):

```bash
git worktree add --detach ../qxml-main b383d298
python3 - <<'PY'
import re
branch = open("multimux/src/output/smooth.rs").read()        # run from the branch worktree
a = branch.index("    /// Byte-for-byte golden: the rendered manifest equals")
b = branch.index("    /// Every attribute value in the rendered manifest is escaped")
test_fn = branch[a:b]                                         # only the test fn
p = "../qxml-main/multimux/src/output/smooth.rs"
main = open(p).read()
marker = "    /// `CodecPrivateData` must carry the H.264 parameter sets in Annex-B form,"
assert marker in main
open(p, "w").write(main.replace(marker, test_fn + marker, 1))
PY
cd ../qxml-main
GOLDEN_BLESS=<this directory> cargo test -p multimux --lib render_manifest_matches_golden --locked
```

The test compares the current output to these files and fails on any byte difference.
Intended differences from main are listed in the multimux CHANGELOG; none is exercised by
these inputs except the one noted under `origin-response-headers.golden`.

## `origin-response-headers.golden`

Byte-for-byte expected HTTP response headers of the origin's shared router
(`multimux/src/origin/mod.rs::add_response_headers` plus the axum route stack), one line per
probe: `path<TAB>status` followed by one `path<TAB>status<TAB>name: value` line per header
(names sorted). Generated from `origin/main` commit `9dd1e31e` (the W2a plan commit) **before**
the axum 0.8 / tower-http 0.7 bump, because `CorsLayer` changes the exact `Access-Control-*`
set on the wire. The HlsOrigin instance token in the instance-named init URI is normalised to
`{instance}` (it is a fresh wall-clock-seeded number per build), and `/metrics`' varying
`Content-Length` (a process-global counter exposition) is omitted, and so is the DASH
`manifest.mpd` probe's: its `availabilityStartTime` is the presentation origin, a wall-clock
instant whose fractional part varies per run (issue #4229), so only that probe's header set is
pinned. Regenerate:

```bash
GOLDEN_BLESS=$PWD/fixtures cargo test -p multimux --all-features --locked \
  --lib origin::tests::origin_response_headers_match_golden
```

The `/cam1/manifest.mpd` probe's `content-length` header is not pinned (issue #4229, see above), because
the body carries the wall-clock presentation origin. Its body length is pinned again through the
`body-length-without-wall-clock-times` line: the test first asserts the `content-length` header equals the
body, then pins the length of the body with the values of `availabilityStartTime` and `publishTime`
replaced by one fixed token (897 bytes). Added after #4260; no other line of the file changed.

`/cam1/master.m3u8` `content-length` is 94, not 84, since #4552 (VP8 in MP4, CMAF, DASH and HLS): the
playlist's `CODECS` value for the VP8 track changed from `vp8` to the RFC 6381 style `vp08.00.00.08`,
which is 10 bytes longer (13 characters for 3) and nothing else in that response changed. That one
line is the whole difference for that probe.

## `whip-response-headers.golden` / `whep-response-headers.golden`

Byte-for-byte expected response HEADERS of the WHIP (`source/whip.rs`) and WHEP
(`output/whep.rs`) signalling endpoints — the `201 Created` / `204 No Content` (OPTIONS
preflight) / `413 Payload Too Large`, plus WHEP's `401 Unauthorized`. Only the status line and
header lines are pinned (the SDP body and its `Content-Length`, the `WWW-Authenticate`
challenge value, the wall-clock `Date`, and the random `ETag` are not — the last two are
normalised to `{date}`/`{etag}`). Generated from `origin/main` commit `9dd1e31e` **before** the axum
0.8 / tower-http 0.7 bump and the WP2.1 move of both endpoints onto an axum router with a
`CorsLayer`. Regenerate:

```bash
GOLDEN_BLESS=$PWD/fixtures cargo test -p multimux --all-features --locked --lib \
  source::whip::tests::whip_response_headers_match_golden \
  output::whep::tests::whep_response_headers_match_golden
```

## `whip-answer.golden` / `whep-answer.golden`

Byte-for-byte expected SDP ANSWER bodies of the WHIP (`source/whip.rs`) and WHEP
(`output/whep.rs`) endpoints, as rendered by `sdp_types::Session::write`. The offer, local
address, ICE credentials, codec config (WHEP), fingerprint and candidate lines are all
caller-supplied through the `render_*_answer_for_test` hooks, so the golden pins only the
`o=`/`c=`/`m=`/attribute LINE ORDERING — the random certificate fingerprint and ephemeral
candidate values never appear.

The offer is **multi-payload-type** (`m=video … 96 97 98`, two H.264 entries plus a VP8 entry)
so the golden pins the WHIP `m=` fmt-list change: main echoed the offer's whole `fmt` list
(`m=video 9 UDP/TLS/RTP/SAVPF 96 97 98`), while the sdp-types answer lists only the chosen
payload type (`… 96`) per RFC 3264 §6.1. Captured (fingerprint normalised to the deterministic
value) from `origin/main` `9dd1e31e` in a throwaway `w2-main-golden` worktree; the WHEP answer
is byte-identical to main (main already listed only the selected PT). See the CHANGELOG.
Regenerate:

```bash
GOLDEN_BLESS=$PWD/fixtures cargo test -p multimux --all-features --locked \
  --test it -- whip_whep_sdp:: whep_sdp_golden::
```

## `dash-mpd.golden` / `ll-dash-mpd.golden`

Byte-for-byte expected DASH (`output::dash::render_mpd_at`) and LL-DASH
(`output::ll_dash::render_ll_dash_mpd_at`) MPD bodies with the `now`-dependent
`@availabilityStartTime` frozen to `2023-11-14T22:13:20Z` (`UNIX_EPOCH +
1_700_000_000s`). Captured before the SP5 jiff migration; the golden is the
witness that no wire byte changed. Regenerate:

```bash
GOLDEN_BLESS=$PWD/fixtures cargo test -p multimux --all-features --locked \
  --lib matches_frozen_now_golden
```

## `dash_mpd_main.golden` / `dash-mpd-window60-main.golden` / `dash-mpd-window3600-main.golden`

Capture-of-record from `origin/main` for the deliberate `xs:duration` change in
W2b-1. Main spells `@timeShiftBufferDepth` as `PT{secs}S`; this branch uses the
balanced jiff spelling (`jiff::fmt::temporal::SpanPrinter`). Below 60 s the two
agree byte-for-byte (`dash_mpd_main.golden` equals `dash-mpd.golden` after
normalising `@availabilityStartTime`); at/above it they differ:

- 60 s: main `PT60S` -> ours `PT1M` (pinned against `dash-mpd-window60-main.golden`
  by `the_over_60s_window_differs_from_main_by_exactly_the_balanced_token`).
- 3600 s: main `PT3600S` -> ours `PT1H` (pinned against
  `dash-mpd-window3600-main.golden` by
  `the_over_an_hour_window_differs_from_main_by_exactly_the_balanced_token`).

Each pinning test asserts the two MPDs differ by EXACTLY that one token, so a
future change that alters any other byte (or silently reverts to `PT60S`) fails.
Captured in a throwaway `origin/main` worktree: add the capture test to main's
own `dash.rs`, run with `GOLDEN_BLESS=<dir>`, then normalise
`@availabilityStartTime` to the frozen value. `ll-dash-mpd.golden` is unaffected
(sub-60 s) and byte-identical to main.

## `rtsp-announce.sdp`

Byte-for-byte expected ANNOUNCE SDP body of the RTSP push transport
(`multimux/src/push/rtsp.rs::build_sdp`), generated from the **pre-`sdp-types` `format!`**
on `origin/main` (commit `25dab1fc`) before SP4.1 moved the body onto `sdp_types::Session`.
The writer reproduces the hand-built body exactly (same line order, same CRLF), so this is
byte-identical to main. To regenerate, add a capture test to **main's own `rtsp.rs`**:

```bash
git worktree add --detach /tmp/multimux-main 25dab1fc
# append to /tmp/multimux-main/multimux/src/push/rtsp.rs a `#[cfg(test)]` fn that writes
# `super::build_sdp()` to `$GOLDEN_OUT/rtsp-announce.sdp`, then:
cd /tmp/multimux-main
GOLDEN_OUT=<this directory> cargo test -p multimux --lib <that test> --locked
```

`GOLDEN_BLESS=<dir>` in the migration's `announce_sdp_golden` test writes the file instead of
asserting.


### Addition after the baseline

`media_doctor_scte35_cues_total{timing="in_future"|"in_past"|"immediate"}`
(post-#2476) reports each SCTE-35 `splice_insert` cue judged against the
program's reference decode timestamp. It is an addition, not a change: every
series the baseline goldens carry still has the same value, and both goldens
predate the family, so `watch_metrics`'s golden test compares the baseline
series one way and names the added family in `ADDED_SINCE_GOLDEN`. Nothing in
the goldens is regenerated.

## signed-url-sign.txt re-pinned (2026-12, #4711)

A signed URL now covers the request method, the path and the whole canonical query (see `broadcast-auth/src/signed_url.rs`), so every signature changes, and `ip` now precedes `sig` in the minted query (`exp&kid&ip&sig`, with `sig` last). Before: `key-a ... exp=1900000000&kid=key-a&sig=RtVuF2RsYjqw7kwY-EUck0kl2l6E4Q2tgUjdvhdtuRY`; after: `exp=1900000000&kid=key-a&sig=D82lQENXf9WHuzPGdIRAjrocjoMfcmcw_N2HTbq9GJU`. The first vector was cross-checked with an independent HMAC-SHA256 over `GET\n/stream/media.m3u8\nexp=...&kid=...`. No other golden changed.
