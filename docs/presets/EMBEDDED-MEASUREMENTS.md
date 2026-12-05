# Embedded measurements

Issue #4834 replaces the `Profile::Embedded` "provisional until measured" markers. Every
value in a `for_profile(Profile::Embedded)` body is exercised by the paths below under the
same preset the crate ships. The budget is **256 MiB of live heap above the harness entry
point**, not a permanent reservation and not a replacement for the 4K-equal per-unit byte
caps (those are hostile-input ceilings and allocate nothing by themselves).

## What was measured

`test_alloc::ProcessPeak` is the process-global counting allocator. Each path enters the
measured window with the fixture already read, calls `ProcessPeak::peak_during`, and reports
the high-water mark of *additional* live bytes. This is heap, not RSS: the reported number
never includes code, stacks, the OS page cache or the fixture bytes held outside the window.
Native CI asserts the same budget in `multimux/tests/embedded_memory.rs`.

| Path | Fixture | Native heap peak | wasm32-wasip1 heap peak | armv7 heap peak |
|---|---|---:|---:|---:|
| TS demux, 1080p | `fixtures/ts/h264-aac-40s.ts` | 428,870 B | not run: see blockers | not run: see blockers |
| TS demux, 4K DV | `private/fixtures/video/dolby-vision/iphone18promax-dv-p8.4-2160p30-7s.ts` | 1,639,760 B | not run: see blockers | not run: see blockers |
| fMP4 demux, 4K DV | `private/fixtures/video/dolby-vision/iphone18promax-dv-p8.4-2160p30-7s.mp4` | 64,791,006 B | not run: see blockers | not run: see blockers |
| TS demux -> segmenter -> LL-HLS trunk, 1080p | `fixtures/ts/h264-aac-40s.ts` | 6,220,824 B | not run: media-plane does not build | not run: see blockers |
| `hls-runtime` client, 1080p TS segment | `fixtures/ts/h264-aac-40s.ts` | 1,741,312 B | 1,597,396 B | not run: see blockers |
| `hls-runtime` client, 1080p fMP4 segment, native harness | `fixtures/mp4/h264-aac-frag.mp4` | 317,407 B | not run: standalone harness uses the TS segment | not run: see blockers |
| `broadcast_client::Config::for_profile(Profile::Embedded, ..)` | generated playlist response | 24,321 B | not run: standalone harness covers the client engine only | not run: see blockers |

Worst native path: **64,791,006 B (~61.8 MiB)**, about 24% of the 256 MiB budget. No Embedded
count or capacity needed lowering; all four per-unit byte caps remain 4K-equal across
profiles. The 4K segmenter path that would consume HEVC-in-TS is not a supported TS-HLS
combination (`OutputFailed(Hevc)`), so the segmenter measurement uses the 1080p AVC capture;
both 4K demux paths use the Dolby Vision capture directly.

## Commands

Native (this also asserts the budget in CI):

```bash
cargo test -p multimux --test embedded_memory --all-features --locked -- --nocapture
```

`wasm32-wasip1` client path, built as a standalone harness because the workspace test targets
pull `tokio`'s unsupported `net`/`fs` features through `test-harness`:

```bash
rustup target add wasm32-wasip1
TMPDIR="$(mktemp -d)"
CARGO_TARGET_DIR="$TMPDIR/wasm-target" \
  cargo build --manifest-path tools/embedded-wasm-harness/Cargo.toml --target wasm32-wasip1
wasmtime --dir=. "$TMPDIR/wasm-target/wasm32-wasip1/debug/embedded-wasm-harness.wasm"
```

The crate-level checks that locate the WASM blockers:

```bash
cargo check -p media-plane --target wasm32-wasip1 --locked
cargo check -p multimux --target wasm32-wasip1 --locked
```

The same standalone harness also reports the comparable native TS-segment heap peak:

```bash
CARGO_TARGET_DIR="$TMPDIR/wasm-target" \
  cargo run --manifest-path tools/embedded-wasm-harness/Cargo.toml
```

### WASM blockers

- `media-plane` does not build: `event-listener`'s `EventListener::wait_deadline` is absent
  on `wasm32-wasip1`, so the trunk's deadline wake-ups cannot compile.
- `multimux` does not build: `socket2` emits `compile_error!("Socket2 doesn't support the
  compile target")`.
- `hls-runtime`, `transmux`, `isobmff`, `broadcast-client` and `hls-runtime`'s client engine
  all check cleanly for the target. The standalone harness exercises the client engine with
  the Embedded presets under wasmtime 51.0.1.

### armv7 blocker

No armv7 peak was measured. The Docker daemon answers `docker info` and runs cached images
(`docker run --rm alpine:latest echo OK` succeeds), but fetching and starting any
`linux/arm/v7` image never completes: both

```bash
docker pull --platform linux/arm/v7 rust:1.95-slim
docker run --rm --platform linux/arm/v7 rust:1.95-slim uname -m
```

produced no progress output for over two minutes and were terminated by PID. `qemu-arm`
is installed locally, but there is no armhf sysroot in the environment from which to run
the cross-built test binary, so no armv7 heap number is reported. The documented Docker
recipe (target directory inside the container, no target directory in the repo) is the
way to complete this row on a host where that image can be fetched.

## Why the markers are gone

Counts and capacities affect memory only through what a path actually holds at once. Every
Embedded preset used by these paths is the shipped `for_profile(Profile::Embedded)` value,
measured above; the timings and retry counts hold no per-event allocations and their largest
queue entries are bounded by the same measured presets. No value was guessed, and a marker
was removed only where the measured preset is under the budget.
