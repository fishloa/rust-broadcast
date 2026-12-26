# multimux

[![Crates.io](https://img.shields.io/crates/v/multimux.svg)](https://crates.io/crates/multimux)
[![docs.rs](https://img.shields.io/docsrs/multimux)](https://docs.rs/multimux)

Multi-input, multi-output live repackaging HTTP origin. It builds tokio+axum servers over `media-plane` trunks and cursors, drives RTSP, RTMP, SRT, HLS, DASH and Smooth ingest sessions, and renders HLS/DASH/Smooth manifests from segment summaries. The crate also ships the `multimux` program (feature `cli`); this crate is `std` only and defines no wire format.

## Install the program

```bash
cargo install multimux
multimux --rtsp rtsp://cam.local/stream --name cam1
```

Flags, config files and examples: [the program's guide](https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/PROGRAM.md). It replaces `cargo install multimux-cli`; if that is installed, `cargo uninstall multimux-cli` first, since cargo does not overwrite the binary of another package.

## Quickstart

Load and validate a config in code, then hand it to `Server`:

```rust
use multimux::config::{Config, InputSpec};

let config = Config::from_json_file(std::path::Path::new("examples/multi-output.json")).unwrap();
config.validate().unwrap();
assert!(!config.routes.is_empty());
assert!(matches!(config.routes[0].input, InputSpec::Rtsp { .. }));

// Running it inside a tokio runtime:
// let request = multimux::ServeRequest::new(config);
// multimux::Server::new(request).serve().await?;
```

`ServeRequest::from_json_file` keeps the file path so `POST /admin/reload` can re-read it. Nothing binds until `Server::serve`.

## How do I...

- Load, validate and inspect a config? `config::Config`, `examples/load_config.rs`.
- Serve an RTSP source to HTTP outputs? `Source`, `Server`, `examples/serve_rtsp.rs`.
- Serve many inputs and outputs from one JSON file? `ServeRequest`, `examples/multi-output.json` (loaded by `examples/load_config.rs`).
- Add an input, output or auth scheme from another crate? `SchemeRegistry`, `InputFactory`, `examples/custom_scheme.rs`.
- Push a trunk to a remote RTMP/RTSP/SRT server, or MPEG-2 TS over UDP/RTP to a `udp://`/`rtp://` destination (`udp_push`, PCR-paced)? `push::PushTransport`, `examples/broadcast-origin.json`.
- Receive or send DASH-IF Live Media Ingest? Inputs `dashif_ingest` (Interface-1) and `dashif_interface2`, outputs `dashif_cmaf_push` (Interface-1) and `dashif_push` (Interface-2); see [docs/COVERAGE.md](docs/COVERAGE.md#dash-if-live-media-ingest).
- Cap one client's share of the request pool? `max_concurrent_requests_per_ip` (opt-in; set it when viewers reach the origin directly), see the security defaults in [docs/COVERAGE.md](docs/COVERAGE.md#security-defaults).
- Decide when a client that stops reading is disconnected? `idle_write_timeout_secs`, see the security defaults in [docs/COVERAGE.md](docs/COVERAGE.md#security-defaults).
- Expose health and Prometheus metrics? `prometheus`, `origin::router`, `examples/broadcast-origin.md`. A push output's state, counts and reconnects: `multimux_push_output_*`, see [docs/COVERAGE.md](docs/COVERAGE.md#push-output-status).
- Inspect or change routes at runtime? `RouteHandle`, `origin::admin`, `examples/broadcast-origin.md`.

## Modules

Configuration and startup: `config`, `dvr`, `origin`.
Data plane: `source`, `route`, `output`, `push`.
Support: `error`, `registry`, `prometheus`, `redact`.

## Features

All four are on by default, so `cargo install multimux` gives the whole program. A program that embeds the library takes `default-features = false` and names what it needs.

| Feature | Adds |
|---|---|
| `cli` | the `multimux` program: command line and logging subscriber (`clap`, `tracing-subscriber`) |
| `tls` | `rtsps://` sources and push targets, with a private CA (`ca_certificate_pem_file`) and a client certificate (`client_certificate`) where the server needs them |
| `whip` | the WHIP input (WebRTC ingest) |
| `whep` | the WHEP output (WebRTC playback) |

## Spec citations

This is an HTTP application, not a wire parser. HLS is RFC 8216/8216bis, DASH ISO/IEC 23009-1, Smooth MS-SSTR, RTSP RFC 2326 and WHIP/WHEP RFC 9725; the layouts stay in their own crates.

Full configuration shape, input/output coverage, security defaults, admin API and design notes: [docs/COVERAGE.md](docs/COVERAGE.md).
