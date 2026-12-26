# isobmff-tokio

[![crates.io](https://img.shields.io/crates/v/isobmff-tokio.svg)](https://crates.io/crates/isobmff-tokio)
[![docs.rs](https://img.shields.io/docsrs/isobmff-tokio)](https://docs.rs/isobmff-tokio)
[![License](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#licence)
[![MSRV](https://img.shields.io/badge/MSRV-1.95.0-blue.svg)](#msrv)

Reads an MP4 (ISO base media file) from a tokio `AsyncRead + AsyncSeek` source, one sample at a time, without loading the file. It runs the `isobmff` sans-IO reader for you.

```toml
[dependencies]
isobmff-tokio = "0.2"
isobmff = "0.2"
broadcast-core = "0.1"
tokio = { version = "1", features = ["fs", "rt", "macros"] }
```

## Quick start

Open a file, step through it and count the samples (the path is a file from this repository's `fixtures/`; use your own):

```rust
use isobmff::driver::DriverStep;
use isobmff::{Limits, ReaderConfig};
use isobmff_tokio::AsyncFileReader;

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let file = tokio::fs::File::open("../fixtures/mp4/progressive/av-prog.mp4").await?;
    let limits = Limits::for_profile(broadcast_core::Profile::Server);
    let mut reader = AsyncFileReader::new(file, ReaderConfig::new(limits)).await?;
    let mut samples = 0;
    loop {
        match reader.step().await? {
            DriverStep::Sample(_) => samples += 1,
            DriverStep::Damage(damage) => eprintln!("skipped content: {damage}"),
            DriverStep::Done => break,
            _ => {}
        }
    }
    assert!(samples > 0);
    Ok(())
}
```

`Limits::for_profile` is a complete preset; each cap has a `with_*` setter when your application needs another number.

## What it does

- Answers the byte ranges `isobmff::Reader` asks for and yields `DriverStep::{Tracks, Metadata, Fragment, Sample, Damage, Done}`.
- `read_sample` fetches one sample's bytes on request, so no media payload is held; only one `moov` or `moof` is held at a time.
- `seek_to`, `plan` and `order` expose seeking and the sample index.
- Reuses the blocking driver's buffer-sizing helpers and `DriverError`, so the two drivers cannot drift.

## What it does not do

- It needs `AsyncSeek`: there is no forward-only form.
- It parses no boxes itself and knows no codec; that is `isobmff`.
- It chooses no limit: every cap is the application's, through `Limits`.
- It writes nothing; for writing see `isobmff::writer`.

## Standards

None of its own. The box syntax it reads is ISO/IEC 14496-12:2026, implemented in `isobmff`.

## Feature flags

None. The crate always enables `isobmff`'s `std` feature, which holds the blocking driver.

## Examples

```bash
cargo run -p isobmff-tokio --example list_samples -- fixtures/mp4/progressive/av-prog.mp4
cargo run -p isobmff-tokio --example read_sample -- fixtures/mp4/progressive/av-prog.mp4
```

## Related crates

Depends on `isobmff`, `broadcast-core` and `tokio` (feature `io-util`). [Crate map](https://github.com/fishloa/rust-broadcast/blob/main/docs/CRATES.md).

## MSRV

Rust 1.95.0. Needs `std`.

## Licence

MIT OR Apache-2.0, at your option.
