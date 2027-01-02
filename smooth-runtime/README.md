# smooth-runtime

[![crates.io](https://img.shields.io/crates/v/smooth-runtime.svg)](https://crates.io/crates/smooth-runtime)
[![docs.rs](https://img.shields.io/docsrs/smooth-runtime)](https://docs.rs/smooth-runtime)
[![License](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#licence)
[![MSRV](https://img.shields.io/badge/MSRV-1.95.0-blue.svg)](#msrv)

Plays Microsoft Smooth Streaming (MS-SSTR) presentations to ordered, demuxed samples, and (feature `server`) serves one. It does no network I/O: your code performs each fetch the engine asks for.

```toml
[dependencies]
smooth-runtime = "0.7"
broadcast-core = "0.1"
isobmff = "0.2"
# for the quick start below:
# broadcast-common = { version = "15", features = ["std"] }
```

## Quick start

Play a static presentation from files, answering every request the client makes:

```rust
use broadcast_common::bounded::{Limit, read_file_bounded};
use broadcast_core::stage::Instant;
use smooth_runtime::{Action, Output, SmoothClient, SmoothClientConfig, SmoothTuning};
use std::path::Path;

let profile = broadcast_core::Profile::Server;
let config = SmoothClientConfig::new(
    "http://origin.example/Manifest",
    isobmff::Limits::for_profile(profile),
    SmoothTuning::for_profile(profile),
);
let mut client = SmoothClient::new(config);

const RESPONSE: Limit = Limit::new("Smooth response file", 4 << 20);
let now = Instant::from_micros(0);
let (mut tracks, mut samples) = (0, 0);
while !client.is_ended() {
    while let Some(action) = client.poll(now) {
        match action {
            Action::FetchManifest { id, .. } => {
                let manifest = read_file_bounded(Path::new("../fixtures/smooth/av/Manifest"), RESPONSE).unwrap();
                client.on_manifest(id, &manifest, now);
            }
            Action::FetchFragment { id, url, .. } => {
                let path = url.path().replace("%28", "(").replace("%29", ")");
                let body = read_file_bounded(Path::new(&format!("../fixtures/smooth/av{path}")), RESPONSE).unwrap();
                client.on_fragment(id, &body, now);
            }
            _ => {}
        }
    }
    while let Some(output) = client.next_output() {
        match output {
            Output::Tracks(set) => tracks = set.len(),
            Output::Sample { .. } => samples += 1,
            Output::Fatal(error) => panic!("{error}"),
            _ => {}
        }
    }
}
assert_eq!(tracks, 2);
assert!(samples > 0);
```

The files are from this repository's `fixtures/smooth/`. In an application the two `match` arms perform HTTP GETs. `Instant` is the caller's monotonic clock, and `next_deadline` says when to call back.

## What it does

- The pull client, `SmoothClient`: fetches and refreshes the manifest, selects streams and the video `QualityLevel` (through a caller `QualitySelector`), enumerates chunks, resolves fragment URLs, joins a live presentation a set number of fragments behind the edge, discovers each stream's track id from its first fragment, synthesizes the init segment from `CodecPrivateData`, and rebases each fragment's samples onto its `tfxd` start.
- Retries and discontinuities: asks the caller to retry a failed fetch (`Output::Retry`; the caller owns the wait); skips a failed live fragment with a discontinuity, and ends a static presentation.
- Every drop reaches the caller as `Output::Damage`; see [docs/DAMAGE.md][damage].
- The live origin, `server::SmoothOrigin` (feature `server`): renders the client manifest and resolves fragment requests from a `media_plane::Trunk`; see [docs/ORIGIN.md][origin].
- Manifest syntax is `broadcast-smooth`; init segment and fMP4 demux come from `transmux`. `broadcast-client` and `multimux` are adapters over this crate.

## What it does not do

- It performs no I/O, reads no clock and sleeps never; every instant is an argument.
- It refuses, as typed fatal errors, a manifest with a `Protection` element and a fragment with PIFF/CENC sample-encryption boxes. It does not decrypt.
- The client does not play `text` streams (the origin renders them).
- It chooses no limit or retry count: `SmoothTuning` and the `isobmff` limits come from the caller (`for_profile` presets are a starting point).

## Standards

| Standard and edition | What you can use | Read / write | Still missing |
|---|---|---|---|
| Microsoft MS-SSTR (the revision `broadcast-smooth` cites) | Client: the manifest and its refresh, fragment requests and responses of video and audio streams, live join and DVR window | client | text streams (the client does not play them), protected content (refused with a typed error), the manifest element listed as missing in `broadcast-smooth` |
| Microsoft MS-SSTR | Server: the client manifest and fragment responses from a `media_plane::Trunk` (feature `server`) | server | protection signalling |

## Feature flags

| Feature | Default | Enables | Needs `std` |
|---|---|---|---|
| `std` | yes | The standard library, forwarded to dependencies | yes |
| `server` | no | The live origin and the `media-plane` dependency | implies `std` |

## Examples and tests

`cargo run -p smooth-runtime --example play_static` and `cargo run -p smooth-runtime --example play_live -- --look-ahead 0`. Tests: behaviour goldens of the two former clients (`fixtures/golden/smooth/pull-*.txt`), engine tests over `fixtures/smooth`, a no-clock source guard and the `smooth_client` fuzz target.

## Related crates

Depends on `broadcast-smooth`, `transmux`, `isobmff`, `broadcast-net`, `broadcast-core`, `broadcast-bitstream`; optional `media-plane`. [Crate map](https://github.com/fishloa/rust-broadcast/blob/main/docs/CRATES.md).

## MSRV

Rust 1.95.0. Needs `std`.

## Licence

MIT OR Apache-2.0, at your option.

[damage]: https://github.com/fishloa/rust-broadcast/blob/main/smooth-runtime/docs/DAMAGE.md
[origin]: https://github.com/fishloa/rust-broadcast/blob/main/smooth-runtime/docs/ORIGIN.md
