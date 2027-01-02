# broadcast-codec

[![crates.io](https://img.shields.io/crates/v/broadcast-codec.svg)](https://crates.io/crates/broadcast-codec)
[![docs.rs](https://img.shields.io/docsrs/broadcast-codec)](https://docs.rs/broadcast-codec)
[![License](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#licence)
[![MSRV](https://img.shields.io/badge/MSRV-1.95.0-blue.svg)](#msrv)

The meeting point between the rust-broadcast crates and an outside audio or video codec library: frame types, the `Decoder` and `Encoder` traits a codec adapter implements, and a registry that picks one adapter per codec.

**This crate contains no codec.** A library such as `symphonia` or `rav1e` is wrapped in an adapter crate that you write or take from elsewhere; no adapter ships in this repository.

```toml
[dependencies]
broadcast-codec = "0.1"
broadcast-core = "0.1"
```

## Quick start

Register a provider, state a preference, and ask the registry which providers could decode AAC:

```rust
use std::num::NonZeroU32;

use broadcast_core::timescale::Timescale;
use broadcast_codec::{CodecDescriptor, CodecError, CodecId, CodecParameters, CodecProvider, Decoder, Direction, Encoder, EncoderConfig, Preference, ProviderInfo, Registry};

struct Alpha;

impl CodecProvider for Alpha {
    fn name(&self) -> &str {
        "alpha"
    }
    fn info(&self) -> ProviderInfo {
        ProviderInfo::new("alpha", "0.1.0")
    }
    fn descriptors(&self) -> Vec<CodecDescriptor> {
        vec![CodecDescriptor::new("alpha", "aac_alpha", CodecId::Aac, Direction::Decode)]
    }
    fn make_decoder(&self, _: &str, _: &CodecParameters) -> Result<Box<dyn Decoder>, CodecError> {
        Err(CodecError::unsupported("this example builds no decoder"))
    }
    fn make_encoder(&self, _: &str, _: &EncoderConfig) -> Result<Box<dyn Encoder>, CodecError> {
        Err(CodecError::unsupported("this example builds no encoder"))
    }
}

let registry = Registry::new()
    .with(Box::new(Alpha))?
    .prefer(Preference::new(CodecId::Aac, "alpha"));
let rate = NonZeroU32::new(48_000).ok_or("sample rate")?;
let parameters = CodecParameters::new(CodecId::Aac, Timescale::from_nonzero(rate));
assert_eq!(registry.candidates(CodecId::Aac, Direction::Decode).len(), 1);
assert!(registry.decoder(&parameters).is_err());
# Ok::<(), Box<dyn std::error::Error>>(())
```

A complete decoder that turns 16-bit PCM packets into frames is in the crate-root guide on [docs.rs](https://docs.rs/broadcast-codec) and in `examples/pcm_passthrough.rs`.

## What it does

- Names streams: `CodecId`, `CodecParameters`, `CodecProfile` (`h264/high10`, `aac/lc`), `Packet`, `AudioFrame`, `VideoFrame`, `Frame`.
- Defines the sans-IO `Decoder` and `Encoder` traits: `send` one input, `receive` until `Ok(None)`, `finish` at the end, `receive` until drained.
- Chooses an implementation: `Registry` holds `CodecProvider` adapters and selects by preference, selector and profile, with an optional fallback to the next candidate.
- Applies gapless trim for lossy audio (`TrimStage`, `Registry::trimmed_decoder`).
- Reports what is available: `Registry::inventory` and `render_inventory`, probing only when asked.

Details, one subject per page: [vocabulary][vocabulary], [driving contract and configuration records][contract], [gapless trim][gapless_trim], [providers, selection rule, preferences as text, inventory][registry].

## What it does not do

- It decodes and encodes nothing; there is no built-in codec, no static registry and no link-time registration.
- It never probes a hardware codec unless the caller asks (`inventory(true)`).
- It ignores no encoder option: an unknown `EncoderConfig` key is `CodecError::Refused`.
- The API is `0.x` and expected to change while real codecs are brought through it.

## Standards

None implemented as a wire format. Codec names and profiles label streams; they are not parsed here (see `broadcast-bitstream`).

## Feature flags

| Feature | Default | Enables |
|---|---|---|
| `std` | yes | Forwards `std` to `broadcast-core`. The crate is `#![no_std]` + `alloc` either way. |

## Related crates

Depends only on `broadcast-core`. `transmux`'s optional `codec` feature runs a track through a decoder and encoder from a `Registry`. [Crate map](https://github.com/fishloa/rust-broadcast/blob/main/docs/CRATES.md).

## MSRV

Rust 1.95.0. Not in the CI bare-metal build list.

## Licence

MIT OR Apache-2.0, at your option.

[contract]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-codec/docs/CONTRACT.md
[gapless_trim]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-codec/docs/GAPLESS-TRIM.md
[registry]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-codec/docs/REGISTRY.md
[vocabulary]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-codec/docs/VOCABULARY.md
