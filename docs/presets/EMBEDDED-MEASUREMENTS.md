# Embedded measurements

Issue #4834 replaces the `Profile::Embedded` "provisional until measured" markers with three
truthful states: measured where a path constructs the preset, a plain reason where a value is
a timing or retry count, and an explicit provisional marker with the missing path named. The
budget is **256 MiB of live heap above the harness entry point**, not a permanent reservation
and not a replacement for the 4K-equal per-unit byte caps.

`test_alloc::ProcessPeak` is the process-global counting allocator. Each path enters the
measured window with the fixture already read, calls `ProcessPeak::peak_during`, and reports
the high-water mark of *additional* live bytes (heap, not RSS). Native CI asserts the same
budget in `multimux/tests/embedded_memory.rs`.

| Path | Fixture | Native heap peak | wasm32-wasip1 | armv7 |
|---|---|---:|---|---|
| TS demux, 1080p | `fixtures/ts/h264-aac-40s.ts` | 428,870 B | not run: blockers | not run: blockers |
| TS demux, 4K DV | `private/.../iphone18promax-dv-p8.4-2160p30-7s.ts` | 1,639,760 B | not run | not run |
| fMP4 demux, 4K DV | `private/.../iphone18promax-dv-p8.4-2160p30-7s.mp4` | 64,791,006 B | not run | not run |
| TS-HLS -> trunk, 1080p | `fixtures/ts/h264-aac-40s.ts` | 1,080,966 B | not run: media-plane | not run |
| `hls-runtime` client, fMP4 | `fixtures/mp4/h264-aac-frag.mp4` | 317,407 B | 1,597,396 B (TS segment) | not run |
| `broadcast_client::Config::for_profile(Embedded, Hls)` | generated playlist | 24,321 B | not run | not run |
| DVB-SI demux + EPG (every EIT table) | `private/fixtures/ts/france-tnt-uhf32-si-audio.ts` | 64,312 B | not run | not run |
| `dash-runtime` client pull, Embedded `DashConfig` | `fixtures/dash/manifest.mpd` | 242,966 B | not run | not run |
| SRT loopback rendezvous, 512 packets from 1080p capture | `fixtures/ts/h264-aac-40s.ts` | ~1.18 MB (varies by a few hundred bytes run to run) | not run | not run |
| RTMP ingest, Embedded client/server | `fixtures/flv/av.flv` | 383,406 B | not run | not run |
| FLV demux | `fixtures/flv/av.flv` | 360,530 B | not run | not run |
| PS demux | `fixtures/ps/h264-ac3.ps` | 399,717 B | not run | not run |
| Interleave stage | FLV fixture samples | 512,410 B | not run | not run |

Worst native path: **64,791,006 B (~61.8 MiB)**, about 24% of the budget. No Embedded count
or capacity needed lowering; per-unit byte caps remain 4K-equal. HEVC-in-TS is not a supported
TS-HLS output (`OutputFailed(Hevc)`), so the segmenter row uses the 1080p AVC capture; both
4K demux rows use the Dolby Vision capture.

## Preset coverage

`Measured (#4834)` is used only where a harness path calls `for_profile(Profile::Embedded)`,
uses that value to process fixture bytes, and asserts real work. The exact covered set is:
`broadcast-dash/src/limits.rs`, `broadcast-hls/src/limits.rs`, `dash-runtime` client config and
limits, `dvb-si` demux/EPG/EIT key presets, `hls-runtime` client bounds, `isobmff/src/limits.rs` (except the still-image item limits),
`media-plane` trunk/publish-queue/program-segmenter presets, `rtmp-runtime` presets,
`srt-runtime` presets (except the listener-only unrouted and accept queues), and `transmux` TS/FLV/PS/interleave/segmenter presets. The SRT row is a
real tokio rendezvous over loopback UDP: the sender and receiver both use Embedded handshake
and `IoConfig`, deliver 512 payload packets cut from the 1080p TS capture, and assert every
packet arrived byte for byte. The EPG row feeds every EIT table of the France TNT capture and asserts
the store holds events.

Every other memory value is marked `Provisional until measured (#4834)` and names the missing
path: `broadcast-auth` cookies/challenges; all `broadcast-client` source tuning;
`buffering-runtime`; `broadcast-common` XML limits; `broadcast-smooth`; caption conversion;
`dvb-conformance`; `dvb-si` carousel, collector, mux and services; `dvb-t2mi`; DVR; HLS origin;
media-doctor; `media-plane` audio/ingress/TS-session/file-stream; MPEG-PS; RTSP; SCTE-35;
SSAI; `isobmff` GPMF and still-image item limits (`ItemReader`); `srt-runtime` listener queues; `transmux` RTP; ts-remux; TTML; WebRTC. Timing, retry, interval and rate
values carry a one-line reason instead of a measurement claim.

## Commands

Native harness (CI gate):

```bash
cargo test -p multimux --test embedded_memory --all-features --locked -- --nocapture
```

WASM client path:

```bash
rustup target add wasm32-wasip1
TMPDIR="$(mktemp -d)"
CARGO_TARGET_DIR="$TMPDIR/wasm-target" \
  cargo build --manifest-path tools/embedded-wasm-harness/Cargo.toml --target wasm32-wasip1
wasmtime --dir=. "$TMPDIR/wasm-target/wasm32-wasip1/debug/embedded-wasm-harness.wasm"
cargo check --manifest-path tools/embedded-wasm-harness/Cargo.toml --locked
```

Blocker checks:

```bash
cargo check -p media-plane --target wasm32-wasip1 --locked
cargo check -p multimux --target wasm32-wasip1 --locked
```

`media-plane` fails because `EventListener::wait_deadline` is absent on `wasm32-wasip1`;
`multimux` fails on socket2's `compile_error!("Socket2 doesn't support the compile target")`.
`hls-runtime`, `transmux`, `isobmff`, `broadcast-client` and the HLS client engine check cleanly.
The WASM row was produced by wasmtime 51.0.1; the standalone harness is checked natively in CI.

No armv7 peak was measured. Docker answers `docker info` and runs cached images, but
`docker pull --platform linux/arm/v7 rust:1.95-slim` and the matching `docker run` produced no
progress output for over two minutes and were terminated by PID. `qemu-arm` is installed but
there is no armhf sysroot here, so no armv7 number is reported. The documented recipe (target
directory inside the container, never in the repo) is how to complete those rows elsewhere.
