# Contributing

For people who change this repository. How to use the crates is in the
[documentation](README.md).

Work is tracked in [issues](https://github.com/fishloa/rust-broadcast/issues) and
arrives by pull request. [CLAUDE.md](../CLAUDE.md) has the commands CI runs and the
rules of the code. Contributions are accepted under MIT and Apache-2.0, like the
rest. Report a vulnerability as [SECURITY.md](../SECURITY.md) describes.

## Writing and accepting code

| Page | What it answers |
|---|---|
| [API-CONVENTIONS.md](API-CONVENTIONS.md) | The rules every public interface follows. |
| [CRATE-ACCEPTANCE.md](CRATE-ACCEPTANCE.md) | What a new crate must meet. |
| [DESCRIPTOR-ACCEPTANCE.md](DESCRIPTOR-ACCEPTANCE.md) | What a new descriptor, table or coded enum must meet. |
| [extending.md](extending.md) | How a new parser plugs into the existing registries. |
| [CLI-STANDARD.md](CLI-STANDARD.md) | How every command-line tool behaves. |
| [FIXTURES.md](FIXTURES.md) | Where test files live, and how a test loads them. |
| [demux-damage-matrix.md](demux-damage-matrix.md) | What each reader does with damaged input. |
| [adr/](adr/) | Recorded decisions on the architecture. |

## Writing documentation

| Page | What it answers |
|---|---|
| [DOC-STANDARD.md](DOC-STANDARD.md) | What a README and the documentation of a crate contain, where a page lives, how it links. |
| [crates-index.toml](crates-index.toml) | The hand-written input of [CRATES.md](CRATES.md); run `tools/gen-crate-index.py` after a change. |

The Rust programs in [GETTING-STARTED.md](GETTING-STARTED.md) and in
[guides/](guides/) are compiled in CI as documentation tests of `test-harness`; the
page is the only copy. After a change, run what the page prints and correct its
output.

## Releasing

| Page | What it answers |
|---|---|
| [RELEASE-DOCS.md](RELEASE-DOCS.md) | What documentation every release must produce, and where. |
| [RELEASE-AUDIT.md](RELEASE-AUDIT.md) | The checks before every tag. |
| [AUDIT-LEDGER.md](AUDIT-LEDGER.md) | Which transcriptions of standards have been compared with the original. |

## Designs

Why a crate is built the way it is. The code and the crate's own documentation win
where they differ.

| Crate or subject | Pages |
|---|---|
| `broadcast-client` | [DESIGN.md](broadcast-client/DESIGN.md) |
| `broadcast-codec` | [review of the traits](broadcast-codec/OXIDEAV-REVIEW.md), [review of the video frame](broadcast-codec/VIDEO-FRAME-REVIEW.md) |
| `buffering-runtime` | [DESIGN.md](buffering-runtime/DESIGN.md), [measurements](buffering-runtime/TRACE-ANALYSIS.md) |
| `dash-runtime` | [client](dash-runtime/DESIGN.md), [server](dash-runtime/SERVER.md), [DASH-IF ingest](dashif-ingest/DESIGN.md) |
| `dvr-runtime` | [DESIGN.md](dvr-runtime/DESIGN.md) |
| `rtsp-runtime` | [RTSP 2.0](rtsp-runtime/RTSP2-DESIGN.md) |
| `smooth-runtime` | [what was tried and not kept](smooth-runtime/DESIGN.md) |
| HLS | [key-frame playlists](hls-iframe/DESIGN.md), [comparison with Apple's authoring rules](hls-apple-conformance/README.md) |
| Picture size and shape | [DESIGN.md](display-geometry/DESIGN.md) |
| Limits for small devices | [measurements](presets/EMBEDDED-MEASUREMENTS.md) |
| Larger changes that span crates | [superpowers/specs/](superpowers/specs/) |

## Standards

The texts of the standards, their transcriptions and the registries made from them
are in the private submodule `private/`, which only maintainers can load. Code and
pages cite a path in it together with the clause. Tests that need it say so and are
skipped without it. Never put text of a standard into a public file.

## CI machine for Apple's validator

`.github/workflows/ci.yml`'s `mediastreamvalidator-oracle` job needs a self-hosted
macOS runner with Apple's `mediastreamvalidator` on `PATH`. Apple ships it only
in Additional Tools for Xcode behind a Developer-account login, so it cannot be
installed unattended on a GitHub-hosted runner.

To enable the job: register a self-hosted runner on the macOS host with the
labels `self-hosted` and `macos` (Actions -> repository settings -> Runners ->
New self-hosted runner), install Additional Tools for Xcode there, put the
`mediastreamvalidator` binary on the runner's `PATH`, then set the repository
variable `MACOS_MSV_RUNNER` to `true`. With the variable unset or `false`, the
job is skipped, so an unprovisioned repository never leaves PRs pending until
the job times out. Fork PRs cannot reach the runner: the job's `if` permits only
pushes and same-repository PRs. The job sets `REQUIRE_MSV=1`, so a missing tool
fails instead of skipping, and restores private fixtures with
`REQUIRE_PRIVATE_FIXTURES=1` so the `hls/spec` calibration case runs too.

## CI browser tests

The `browser tests` job of `.github/workflows/ci.yml` opens a real Chromium through Playwright for the `multimux` tests that need one: `seam_tests::dash_av_dashjs` (dash.js 5.2.0, vendored, and Shaka Player 5.4.0 play the DASH of a route with sound and read back level, pitch and frames), `lldash_dashjs` (low-latency DASH), `whip_ingest` and `whep_egress` (WebRTC). It sets `REQUIRE_BROWSER_TESTS=1`, so a missing `node`, Playwright package, Chromium or harness file fails a test instead of skipping it (`test_fixtures::process::browser::ready`, the one gate); the same variable lifts the `RUST_BROADCAST_SOAK` opt-in of `whep_egress`. Playwright and Shaka Player are pinned by `multimux/tests/assets/bun.lock`, installed with `bun install --frozen-lockfile`; Chromium is cached under that lock file's hash. The fixtures are public, so a fork pull request runs the same tests. The job runs on every change that is not markdown only.

Run it locally:

```bash
(cd multimux/tests/assets && bun install --frozen-lockfile && bunx playwright install chromium)
REQUIRE_BROWSER_TESTS=1 cargo nextest run -p multimux --all-features --locked --profile ci \
  -E 'test(/real_browser_/) | test(/seam_tests::dash_av_dashjs::/) | binary(lldash_dashjs)'
```

Without `REQUIRE_BROWSER_TESTS=1` each test prints `SKIP <test>: <why>` and passes. Making the job a required status check is a repository setting.
