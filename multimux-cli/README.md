# multimux-cli

[![crates.io](https://img.shields.io/crates/v/multimux-cli.svg)](https://crates.io/crates/multimux-cli)

The `multimux` command: a just-in-time repackaging HTTP origin. It pulls live inputs (RTSP from flags; RTP, SRT, TS over UDP or HTTP, HLS, DASH or Smooth pulls, RTMP and local files from a config file) and serves each one as LL-HLS, DASH and the other outputs the `multimux` library supports, optionally relaying it to SRT, RTMP or RTSP servers at the same time. The binary is a thin front end: it parses flags or a JSON config into a `multimux::config::Config` and runs the origin until Ctrl-C or `SIGTERM`, which drains in-flight requests and every route's ingest. The engine, the config schema and the standards table live in the [`multimux`](https://docs.rs/multimux) crate.

Two forms: a single-route quick start from flags (one RTSP camera, LL-HLS and optionally DASH, optional push relays), and `--config <FILE>` for any number of routes over every input and output the library has. Anything the flags cannot say (other inputs, LL-DASH, Smooth, TS-HLS, DVR, output authentication, the admin API) is a config file setting. Samples are never transcoded.

## Quick start

```bash
cargo install multimux-cli      # installs the `multimux` binary
multimux --rtsp rtsp://cam.local/stream --name cam1
curl http://localhost:8080/cam1/master.m3u8
```

This pulls the RTSP camera and serves it as LL-HLS at `http://localhost:8080/cam1/media.m3u8`, with the multivariant playlist at `master.m3u8`.

## How do I...

- Serve one RTSP camera as LL-HLS: `--rtsp <URL> --name <NAME>` (example 1 below).
- Serve DASH from the same ingest as well: `--dash`, or `--outputs llhls,dash`; the MPD is `/<name>/manifest.mpd`.
- Relay the stream to other servers while serving it: `--srt-push <URL>`, `--rtmp-push <URL>`, `--rtsp-push <URL>`, `--udp-push <URL>` (MPEG-2 TS to `udp://host:port` or RFC 2250 RTP to `rtp://host:port`), each repeatable.
- Trade latency against reloads and memory: `--target-duration <SECS>`, `--part-ms <MS>`, `--window <N>`; the [latency notes](https://github.com/fishloa/rust-broadcast/blob/main/multimux/examples/broadcast-origin.md) explain the choices.
- Listen on another address or port: `--bind <ADDR>`.
- Serve many routes, or inputs other than RTSP: `--config <FILE>` (example 2 below, and [`multi-output.json`](https://github.com/fishloa/rust-broadcast/blob/main/multimux/examples/multi-output.json)).
- Loop a local file as a live source: a `file` input in the config (example 3 below, and [`file-slate.json`](https://github.com/fishloa/rust-broadcast/blob/main/multimux/examples/file-slate.json)).
- Put the outputs behind a reverse proxy's authentication: `output_auth` with the `forwarded` scheme, see [`reverse-proxy.json`](https://github.com/fishloa/rust-broadcast/blob/main/multimux/examples/reverse-proxy.json).
- Hand out signed URLs and change routes at run time: `output_auth` with the `signed_url` scheme and the `admin` block, see [`broadcast-origin.json`](https://github.com/fishloa/rust-broadcast/blob/main/multimux/examples/broadcast-origin.json) and its [walk-through](https://github.com/fishloa/rust-broadcast/blob/main/multimux/examples/broadcast-origin.md).
- Check that the origin is up: `/healthz` and `/readyz` (exempt from the request limits), and `/metrics` for Prometheus.
- See more or less logging: `RUST_LOG` in `EnvFilter` syntax, for example `RUST_LOG=multimux=debug`; the default is `info`.

## Commands and flags

There are no subcommands: `multimux` takes either the quick-start flags or `--config`.

| Flag | Default | Meaning |
|---|---|---|
| `--config <FILE>` | none | JSON config describing the routes and the segmentation, window and bind parameters. Conflicts with `--rtsp` and `--name`. |
| `--rtsp <URL>` | none | Quick start: the RTSP source to pull. Requires `--name`. |
| `--name <NAME>` | none | Quick start: the served stream name, the URL path segment. Requires `--rtsp`. |
| `--bind <ADDR>` | `0.0.0.0:8080` | The `host:port` the HTTP origin binds. |
| `--target-duration <SECS>` | `4` | Target full-segment duration, in seconds. |
| `--part-ms <MS>` | `500` | LL-HLS part target, in milliseconds. |
| `--window <N>` | `8` | Rolling window depth: full segments kept in memory. |
| `--outputs <LIST>` | `llhls` | Quick start: comma-separated outputs, `llhls` and `dash`. Ignored with `--config`, where each route sets its own `outputs`. |
| `--dash` | off | Quick start shorthand for `--outputs llhls,dash`. |
| `--srt-push <URL>` | none | Push to a remote SRT listener (caller mode), unencrypted; a passphrase needs a config file. Repeatable. |
| `--rtmp-push <URL>` | none | Push to a remote RTMP server (client publish); `rtmps://` for RTMP over TLS. Repeatable. |
| `--rtsp-push <URL>` | none | Push to a remote RTSP server (`ANNOUNCE`/`RECORD`); `rtsps://` for RTSP over TLS. Repeatable. |
| `--udp-push <URL>` | none | Push MPEG-2 TS to `udp://host:port` (raw TS) or `rtp://host:port` (RFC 2250 RTP). Repeatable. |
| `-h`, `--help` | | Print help; `--help` prints the long form. |
| `-V`, `--version` | | Print the version. |

## Worked examples

### 1. Single camera, LL-HLS

```bash
multimux --rtsp rtsp://cam.local/stream --name cam1
curl http://localhost:8080/cam1/master.m3u8
```

Serves `http://localhost:8080/cam1/media.m3u8` (LL-HLS). Add `--dash` to also serve `http://localhost:8080/cam1/manifest.mpd` from the same ingest, and `--srt-push srt://relay:9000` to relay it.

### 2. Many routes from a config file

```bash
multimux --config routes.json
```

```json
{
  "bind": "0.0.0.0:8080",
  "routes": [
    { "name": "cam1", "input": { "type": "rtsp", "url": "rtsp://host/stream1" } },
    { "name": "cam2", "input": { "type": "rtsp", "url": "rtsp://host/stream2" }, "outputs": ["llhls", "dash"] }
  ]
}
```

### 3. A local file as a live source (no camera needed)

Verified against the committed capture `fixtures/ts/h264-aac.ts`:

```bash
cat > slate.json <<'EOF'
{ "bind": "127.0.0.1:18080",
  "routes": [ { "name": "slate",
                "input": { "type": "file", "path": "fixtures/ts/h264-aac.ts" },
                "outputs": ["llhls", "dash"] } ] }
EOF
multimux --config slate.json &
curl -s -o /dev/null -w "%{http_code}\n" http://127.0.0.1:18080/healthz     # 200
curl -s http://127.0.0.1:18080/slate/master.m3u8                            # #EXTM3U ... media.m3u8
curl -s -o /dev/null -w "%{http_code}\n" http://127.0.0.1:18080/slate/manifest.mpd   # 200
```

The container is identified with `container-probe`, so the file may be TS, fMP4, progressive MP4, Matroska/WebM, MPEG-PS or FLV; the route loops by default.

More ready-made configs live in [`multimux/examples/`](https://github.com/fishloa/rust-broadcast/tree/main/multimux/examples): a 40-camera fleet, a reverse-proxy `forwarded` setup, many outputs from one ingest, and signed-URL egress with an admin API.

## Feature flags

| Feature | Default | Adds |
|---|---|---|
| `tls` | yes | `rtsps://` sources, `rtsps://` and `rtmps://` push targets |
| `whip` | yes | the `whip` input (WHIP, RFC 9725) |
| `whep` | yes | the `whep` output (WHEP) |

Each passes on to the `multimux` feature of the same name. `--no-default-features` gives a smaller program without WebRTC and TLS; a configuration that needs a missing feature is refused at start with a message that names it. Nothing listens for WebRTC unless a route configures a `whip` input or a `whep` output. A `whip` input has no login check and is refused on an address that is not loopback unless the configuration sets `allow_open_ingest`.

## Spec citations

None of its own. The binary delegates to `multimux`, which serves LL-HLS (RFC 8216bis), classic HLS (RFC 8216), MPEG-DASH (ISO/IEC 23009-1) and Smooth Streaming (MS-SSTR), and ingests RTSP (RFC 2326), RTMP, SRT and more; the `multimux` crate carries the per-standard table with editions and status.

## Design notes

Uses `clap` derive with named flags per the workspace CLI standard, and `tracing-subscriber` for logs. The quick-start flags cannot express anything the config file cannot, so the config is the source of truth. The binary is `doc = false` so rustdoc does not race the `multimux` library docs; its interface is documented by `--help` and this README.

## Related crates

`multimux` (the library and the full reference), which is built on `rtsp-runtime`, `rtmp-runtime`, `srt-runtime`, `hls-runtime`, `media-plane`, `transmux` and `broadcast-auth`.

## MSRV and licence

MSRV 1.95.0. Licensed under MIT OR Apache-2.0.
