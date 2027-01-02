# multimux

[![Crates.io](https://img.shields.io/crates/v/multimux.svg)](https://crates.io/crates/multimux)
[![docs.rs](https://img.shields.io/docsrs/multimux)](https://docs.rs/multimux)

A server that takes live streams from cameras and encoders and serves them as HTTP streams that
players can watch: Low-Latency HLS, DASH, Smooth Streaming, TS-HLS, with recording and catch-up
and relays to SRT, RTMP and RTSP. It repackages without changing the picture or sound. The crate
holds the library, and the `multimux` program (feature `cli`); it is `std` only and defines no
wire format.

## Install

```console
cargo install multimux
multimux --rtsp rtsp://cam.local/stream --name cam1 --bind 127.0.0.1:8080
curl http://127.0.0.1:8080/cam1/master.m3u8
```

The program has TLS, WHIP and WHEP built in. A configuration that needs a feature this build
lacks is refused, naming the feature.

## Pages

Each page has one subject and starts with what you can do after it.

| Page | What it covers |
|---|---|
| [Getting started][getting_started] | Install, one camera, open it in a browser, stop it. |
| [Configuration][configuration] | The file: routes, inputs, outputs, defaults, unknown keys, reload. |
| [Inputs][inputs] | Every input: smallest example, options, what to do when it fails. |
| [Outputs][outputs] | Every output: addresses, options, players it works with. |
| [Security][security] | Who can watch, TLS, tokens and signed URLs, reverse proxy, what the log shows. |
| [Admin API][admin_api] | Each endpoint with a request and its answer. |
| [Recording][recording] | DVR, catch-up, disk layout, retention, after a crash. |
| [Production][production] | Reverse proxy, metrics, health, limits, many cameras, upgrades. |
| [Standards][standards] | What can be used of each standard, read or written, and what is missing. |

The same pages are on [docs.rs](https://docs.rs/multimux), as the modules of `multimux::pages`.

## Use the library

```rust
use multimux::config::{Config, InputSpec};

let config = Config::from_json_file(std::path::Path::new("examples/multi-output.json")).unwrap();
config.validate().unwrap();
assert!(!config.routes.is_empty());
assert!(matches!(config.routes[0].input, InputSpec::Rtsp { .. }));
```

Load and validate a config, then hand it to `Server::new(ServeRequest::new(config))` (from
`ServeRequest::from_json_file` keeps the path for `POST /admin/reload`). Nothing binds until
`Server::serve`.

To add an input, an output or an output-auth scheme from another crate, see `SchemeRegistry`
and `examples/custom_scheme.rs`.

## Features

| Feature | Default | Adds |
|---|---|---|
| `cli` | yes | The `multimux` program. |
| `tls` | yes | `rtsps://` sources, `rtsps://` and `rtmps://` push targets. |
| `whip` | yes | The WHIP input, H.264 video only. |
| `whep` | yes | The WHEP output, H.264 video only. |

A program that embeds the library takes `default-features = false` and names what it needs.

## Modules

Configuration and startup: `config`, `dvr`, `origin`. Data plane: `source`, `route`, `output`,
`push`. Support: `error`, `registry`, `prometheus`, `redact`.

See the [workspace crate map](https://github.com/fishloa/rust-broadcast/blob/main/docs/CRATES.md).

## MSRV and licence

MSRV 1.95.0. Licensed under MIT OR Apache-2.0.

[admin_api]: https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/ADMIN-API.md
[configuration]: https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/CONFIGURATION.md
[getting_started]: https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/GETTING-STARTED.md
[inputs]: https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/INPUTS.md
[outputs]: https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/OUTPUTS.md
[production]: https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/PRODUCTION.md
[recording]: https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/RECORDING.md
[security]: https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/SECURITY.md
[standards]: https://github.com/fishloa/rust-broadcast/blob/main/multimux/docs/STANDARDS.md
